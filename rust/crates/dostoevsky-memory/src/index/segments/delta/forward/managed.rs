//! Process-local file pins are independent of descriptor leases. A slot
//! cannot be recycled while a worker holds its handle, even after retirement.
use super::*;
use std::sync::RwLock;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock, Weak,
};
const LIMIT: usize = 128;
fn lease_budget() -> usize {
    static BUDGET: OnceLock<usize> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let limit = std::fs::read_to_string("/proc/self/limits").ok().and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Max open files "))
                .and_then(|l| l.split_whitespace().nth(3)?.parse::<usize>().ok())
        });
        limit.map_or(LIMIT, |n| (n / 8).clamp(1, LIMIT))
    })
}
#[derive(Default)]
struct Registry {
    pins: HashMap<PathBuf, Weak<Pin>>,
    lru: Vec<Arc<Slot>>,
    hand: usize,
}
fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(Default::default)
}
#[derive(Default)]
struct Slot {
    file: RwLock<Option<PageFile>>,
    touched: AtomicBool,
}
pub(super) struct Pin {
    slot: Arc<Slot>,
    path: PathBuf,
    id: u64,
    retired: AtomicBool,
}
impl Drop for Pin {
    fn drop(&mut self) {
        let mut r = registry().lock().unwrap();
        r.lru.retain(|slot| !Arc::ptr_eq(slot, &self.slot));
        self.slot.file.write().unwrap().take();
        if r.pins.get(&self.path).is_some_and(|p| std::ptr::eq(p.as_ptr(), self)) {
            r.pins.remove(&self.path);

            if self.retired.load(Ordering::Acquire) {
                let _ = crate::index::segments::retire_export_file(&self.path);
            }
        }
    }
}
pub(super) enum Handle {
    Raw(PageFile),
    Mounted(Input, u64, std::sync::OnceLock<()>),
    Pinned(Arc<Pin>),
}
impl Handle {
    pub(super) fn from_source(path: PathBuf, id: u64, managed: bool, source: &Source<'_>) -> Result<Self> {
        if source.resolve.is_none() {
            return Self::new(path, id, managed);
        }
        let f = source.open(path)?;
        let handle = Self::Mounted(f, id, std::sync::OnceLock::new());
        if !source.defer {
            handle.check_tag().map_err(from_io)?;
        }
        Ok(handle)
    }
    // Only the verified, generation-pinned bundle input defers this check.
    fn check_tag(&self) -> std::io::Result<()> {
        if let Self::Mounted(file, id, checked) = self {
            if checked.get().is_none() {
                let mut tag = [0; 16];
                let off = file
                    .byte_len()?
                    .checked_sub(16)
                    .ok_or(std::io::ErrorKind::UnexpectedEof)?;
                file.read_exact_at(&mut tag, off)?;
                if &tag[..8] != b"DFWD0014" || tag[8..] != id.to_le_bytes() {
                    return Err(std::io::ErrorKind::InvalidData.into());
                }
                let _ = checked.set(());
            }
        }
        Ok(())
    }
    fn open_checked(p: &Pin) -> std::io::Result<PageFile> {
        let f = PageFile::open(&p.path)?;
        #[cfg(all(test, target_os = "linux", target_pointer_width = "64"))]
        {
            #[cfg(feature = "experimental-v42")]
            super::super::pipeline::random_advice(&f.raw)?;
            #[cfg(not(feature = "experimental-v42"))]
            super::super::pipeline::random_advice(&f)?;
        }
        let mut tag = [0; 16];
        let end = logical(&f)?
            .checked_sub(16)
            .ok_or_else(|| std::io::Error::other("short forward file"))?;
        f.read_exact_at(&mut tag, end)?;
        if &tag[..8] != b"DFWD0014" || tag[8..] != p.id.to_le_bytes() {
            return Err(std::io::Error::other("wrong forward segment"));
        }
        Ok(f)
    }
    pub(super) fn new(p: PathBuf, id: u64, managed: bool) -> Result<Self> {
        if !managed {
            return Ok(Self::Raw(PageFile::open(p).map_err(from_io)?));
        }
        let p = p.canonicalize().map_err(from_io)?;
        let mut r = registry().lock().unwrap();
        if let Some(old) = r.pins.get(&p).and_then(Weak::upgrade) {
            drop(r);
            if old.id != id || old.retired.load(Ordering::Acquire) {
                return Err(bad());
            }
            return Ok(Self::Pinned(old));
        }
        let pin = Arc::new(Pin {
            slot: Arc::default(),
            path: p.clone(),
            id,
            retired: AtomicBool::new(false),
        });
        r.pins.insert(p, Arc::downgrade(&pin));
        Ok(Self::Pinned(pin))
    }
    pub(super) fn retire(&self) {
        if let Self::Pinned(p) = self {
            p.retired.store(true, Ordering::Release)
        }
    }
    fn with<T>(&self, op: impl FnOnce(&PageFile) -> std::io::Result<T>) -> std::io::Result<T> {
        let Self::Pinned(p) = self else {
            let Self::Raw(f) = self else { unreachable!() };
            return op(f);
        };
        loop {
            // A read guard is the lease. Hits never enter the path registry.
            let guard = p.slot.file.read().unwrap();
            if let Some(f) = guard.as_ref() {
                p.slot.touched.store(true, Ordering::Relaxed);
                return op(f);
            }
            drop(guard);
            let mut r = registry().lock().unwrap();
            let mut slot = p.slot.file.write().unwrap();
            if slot.is_some() {
                continue;
            }
            let slots = lease_budget();
            #[cfg(test)]
            let slots = if std::env::var_os("FD64").is_some() { 64 } else { slots };
            if r.lru.len() >= slots {
                // A second revolution gives referenced slots another chance.
                // Never wait for a leased
                // victim while holding the registry or another file lease.
                let mut victim = None;
                for _ in 0..(2 * slots) {
                    let i = r.hand % r.lru.len();
                    r.hand = (i + 1) % slots;
                    if r.lru[i].touched.swap(false, Ordering::Relaxed) {
                        continue;
                    }
                    if let Ok(mut lease) = r.lru[i].file.try_write() {
                        lease.take();
                        victim = Some(i);
                        break;
                    }
                }
                let Some(index) = victim else {
                    drop(slot);
                    drop(r);
                    // Transient leases count in the process FD budget. A
                    // caller holding other leases can nevertheless progress.
                    let f = Self::open_checked(p)?;
                    return op(&f);
                };
                r.lru.swap_remove(index);
            }
            let f = Self::open_checked(p)?;
            *slot = Some(f);
            p.slot.touched.store(true, Ordering::Relaxed);
            r.lru.push(p.slot.clone());
        }
    }
    pub(super) fn read_exact_at(&self, b: &mut [u8], at: u64) -> std::io::Result<()> {
        if let Self::Mounted(f, ..) = self {
            self.check_tag()?;
            return f.read_exact_at(b, at);
        }
        self.with(|f| f.read_exact_at(b, at))
    }
    // Scanning anchors at open must not fill the demand-read lease cache.
    pub(super) fn metadata_probe(&self) -> std::io::Result<Option<Self>> {
        if let Self::Pinned(p) = self {
            return Ok(Some(Self::Raw(Self::open_checked(p)?)));
        }
        Ok(None)
    }
    pub(super) fn byte_len(&self) -> std::io::Result<u64> {
        if let Self::Mounted(f, ..) = self {
            return f.byte_len();
        }
        self.with(logical)
    }
}
// Single writer reserves identities durably before publishing any data.
pub(super) fn reserve(root: &Path) -> Result<u64> {
    let p = root.join("FORWARD-NEXT");
    let id = match pages::read_disk(&p) {
        Ok(b) => number(disk::check(&b)?)?.checked_add(1).ok_or_else(limit)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 1,
        Err(e) => return Err(from_io(e)),
    };
    if path(root, id).exists() {
        return Err(bad());
    }
    let mut b = id.to_le_bytes().to_vec();
    disk::finish(&mut b);
    disk::publish(root, &p, |w| w.write_all(&b))?;
    Ok(id)
}

impl Container {
    fn words(&self) -> [u64; 1024] {
        let mut a = [0; 1024];
        match self {
            Self::Bits(b) => a.copy_from_slice(b.as_ref()),
            Self::Array(v) => {
                for &n in v {
                    a[n as usize / 64] |= 1 << (n % 64)
                }
            }
        }
        a
    }
    fn cardinality(&self, lo: u16, hi: u16) -> u64 {
        match self {
            Self::Array(a) => (a.partition_point(|&v| v <= hi) - a.partition_point(|&v| v < lo)) as u64,
            Self::Bits(b) => {
                let l = lo as usize / 64;
                let h = hi as usize / 64;
                (l..=h)
                    .map(|i| {
                        let mut x = b[i];
                        if i == l {
                            x &= u64::MAX << (lo % 64)
                        }
                        if i == h {
                            x &= u64::MAX >> (63 - hi % 64)
                        }
                        x.count_ones() as u64
                    })
                    .sum()
            }
        }
    }
}
impl Forward {
    pub(in super::super) fn collect_one(&mut self, root: &Path) -> Result<()> {
        self.collect(root, 1, false).map(|_| ())
    }
    // Explicit maintenance only. Measuring exact frame debt requires reading
    // survivors of mixed segments. Never put this sweep on every append.
    pub(in super::super) fn collect(&mut self, root: &Path, limit: usize, weighted: bool) -> Result<usize> {
        if !self.managed {
            return Err(bad());
        }
        if self.accounted && weighted {
            return self.pack_victims(root, limit);
        }
        let mut changed = 0;
        let initial = self.segments.len();

        for ordinal in 0..initial {
            let i = if weighted { initial - 1 - ordinal } else { ordinal };
            if changed == limit {
                break;
            }
            let s = &self.segments[i];
            let lo = s.groups[0].first;
            let hi = s.last;
            if hi < lo {
                return Err(bad());
            }
            let chunks = || self.bits.range((lo >> 16)..=(hi >> 16));
            let live: u64 = chunks()
                .map(|(&k, v)| {
                    v.cardinality(
                        if k == lo >> 16 { lo as u16 } else { 0 },
                        if k == hi >> 16 { hi as u16 } else { u16::MAX },
                    )
                })
                .sum();
            if live > s.rows {
                return Err(bad());
            }
            if live == s.rows || (!weighted && live >= s.rows.div_ceil(2)) {
                continue;
            }
            let survivors = || {
                chunks()
                    .flat_map(|(&k, v)| {
                        v.words().into_iter().enumerate().flat_map(move |(j, mut word)| {
                            std::iter::from_fn(move || {
                                if word == 0 {
                                    return None;
                                }
                                let n = (k << 16) + (j * 64) as u64 + word.trailing_zeros() as u64;
                                word &= word - 1;
                                Some(n)
                            })
                        })
                    })
                    .filter(|o| *o >= lo && *o <= hi)
            };
            if weighted && live != 0 {
                let mut frame = Frame::default();
                let mut bytes = 0u64;
                for off in survivors() {
                    let row = self.read(off, &mut frame)?.ok_or_else(bad)?;
                    // DLIVE014 splits out the suffix and adds ten reference bytes.
                    bytes = bytes
                        .checked_add(row.len() as u64 + 16 + if self.vertical { 10 } else { 0 })
                        .ok_or_else(bad)?;
                }
                let dir = s.groups.last().ok_or_else(bad)?;
                let end = dir.at.checked_add(dir.len.into()).ok_or_else(bad)?;
                let suffix = s
                    .file
                    .byte_len()
                    .map_err(from_io)?
                    .checked_sub(16)
                    .and_then(|n| n.checked_sub(end))
                    .ok_or_else(bad)?;
                let total = s.groups[0].at.checked_add(suffix).ok_or_else(bad)?;
                if bytes > total {
                    return Err(bad());
                }
                if bytes >= total.div_ceil(2) {
                    continue;
                }
            }
            let old_charge = s.hot.as_ref().map_or(0, |a| a.len());
            let mut replacement = Forward {
                vertical: self.vertical,
                accounted: self.accounted,
                managed: true,
                hinted: true,
                used: self.used - old_charge,
                ..Default::default()
            };
            if live != 0 {
                let mut offsets = survivors();
                let mut frame = Frame::default();
                replacement.append(root, 0, &mut vec![], || {
                    let Some(o) = offsets.next() else { return Ok(None) };
                    Ok(Some((doc_key(o), self.read(o, &mut frame)?.ok_or_else(bad)?)))
                })?;
                if replacement.segments.first().map(|r| r.rows) != Some(live) {
                    return Err(bad());
                }
            }
            if self.accounted {
                let n = self.live_bytes.remove(&s.id).ok_or_else(bad)?;
                if replacement.totals().1 != n {
                    return Err(bad());
                }
                self.live_bytes.extend(replacement.live_bytes);
            }
            self.used = replacement.used;
            self.segments.splice(i..=i, replacement.segments);
            changed += 1;
        }
        Ok(changed)
    }
    pub(in super::super) fn retire(&self, old: &Self, root: &Path) {
        if !self.managed {
            return;
        }
        let keep: std::collections::HashSet<_> = self.segments.iter().map(|s| s.id).collect();
        for s in &old.segments {
            if !keep.contains(&s.id) {
                s.file.retire()
            }
        }
        if let (Some(a), Some(b)) = (self.chain.get(), old.chain.get()) {
            for &(id, _, _) in b {
                if !a.iter().any(|e| e.0 == id) {
                    let _ = crate::index::segments::retire_export_file(bitmap(root, id));
                }
            }
        }
    }
}
pub(super) type Chain = Vec<(u64, u64, u32)>;
pub(super) fn bitmap(root: &Path, id: u64) -> PathBuf {
    root.join(format!("bitmap-{id:016x}.bin"))
}
impl Forward {
    // Delta rows encode changed 64-bit words. Rebase at a quarter of
    // the serialized base or after 32 patches, whichever comes first.
    pub(super) fn checkpoint(&self, root: &Path, serial: u64, old: Option<&Self>) -> Result<&Chain> {
        if let Some(c) = self.chain.get() {
            return Ok(c);
        }
        let mut chain = old.and_then(|o| o.chain.get()).cloned().unwrap_or_default();
        let budget = chain
            .first()
            .map_or(0, |v| v.1 / 4)
            .saturating_sub(chain.iter().skip(1).map(|v| v.1).sum());
        let mut delta = vec![];
        let mut base = chain.is_empty() || chain.len() >= 33;
        if !base {
            'outer: for (&k, v) in &self.bits {
                let prior = old.and_then(|o| o.bits.get(&k));
                if prior.is_some_and(|a| Arc::ptr_eq(a, v)) {
                    continue;
                }
                let before = prior.map_or([0; 1024], |p| p.words());
                for (i, word) in v.words().into_iter().enumerate() {
                    if word != before[i] {
                        write_u64(&mut delta, (k << 10) + i as u64);
                        write_u64(&mut delta, word);
                        if delta.len() as u64 > budget || delta.len() >= (1 << 20) {
                            base = true;
                            break 'outer;
                        }
                    }
                }
            }
        }
        if base || !delta.is_empty() {
            let mut sum = 0;
            let mut bytes = 0u64;
            disk::publish(root, &bitmap(root, serial), |w| {
                let mut emit = |b: &[u8]| {
                    sum = dostoevsky_format::crc32c::update(sum, b);
                    bytes += b.len() as u64;
                    w.write_all(b)
                };
                if base {
                    chain.clear();
                    let mut b = Vec::new();
                    for (&k, v) in &self.bits {
                        b.clear();
                        write_u64(&mut b, k);
                        match &**v {
                            Container::Array(a) => {
                                write_u32(&mut b, a.len() as u32);
                                for x in a {
                                    b.extend(x.to_le_bytes())
                                }
                            }
                            Container::Bits(a) => {
                                write_u32(&mut b, u32::MAX);
                                for &x in a.iter() {
                                    write_u64(&mut b, x)
                                }
                            }
                        }
                        emit(&b)?
                    }
                } else {
                    emit(&delta)?
                }
                Ok(())
            })?;
            chain.push((serial, bytes, sum));
        }
        self.chain.set(chain).map_err(|_| bad())?;
        self.chain.get().ok_or_else(bad)
    }
}
impl Forward {
    pub(super) fn restore(&mut self, root: &Path, chain: &Chain, source: &Source<'_>) -> Result<()> {
        for (i, &(id, n, crc)) in chain.iter().enumerate() {
            let file = source.open(bitmap(root, id))?;
            if file.byte_len().map_err(from_io)? != n {
                return Err(bad());
            }
            let mut r = std::io::BufReader::new(file.cursor(0).map_err(from_io)?);
            if i == 0 {
                if self.read_base(r, 0)? != crc {
                    return Err(bad());
                }
                continue;
            }
            if n % 16 != 0 || n > 1 << 20 {
                return Err(bad());
            }
            let mut sum = 0;
            let mut buf = [0u8; 16];
            let mut prev = None;
            for _ in 0..n / 16 {
                r.read_exact(&mut buf).map_err(from_io)?;
                sum = dostoevsky_format::crc32c::update(sum, &buf);
                let index = number(&buf[..8])?;
                if index > u64::MAX >> 6 || prev.is_some_and(|k| k >= index) {
                    return Err(bad());
                }
                prev = Some(index);
                let slot = self
                    .bits
                    .entry(index >> 10)
                    .or_insert_with(|| Arc::new(Container::Array(vec![])));
                let v = Arc::make_mut(slot);
                let word = number(&buf[8..])?;
                if let Container::Bits(b) = v {
                    b[(index % 1024) as usize] = word;
                } else {
                    for i in 0..64 {
                        v.set(((index % 1024) * 64 + i) as u16, word & (1 << i) != 0)
                    }
                }
            }
            if sum != crc {
                return Err(bad());
            }
        }
        Ok(())
    }
}

#[test]
fn managed_retirement_and_delta_recovery() -> Result<()> {
    let root = super::super::super::super::tests::temp_store_dir("gc14");
    let mut f = Forward {
        managed: true,
        ..Forward::hinted()
    };
    let mut rows = (0..10000u64).map(|i| (doc_key(61000 + i * 4), i.to_le_bytes().to_vec()));
    let mut hints = vec![];
    f.append(&root, 1, &mut hints, || Ok(rows.next()))?;
    let crc = f.save(&root, 1)?;
    let pin = Forward::load_with(&root, 1, crc, true)?;
    let mut next = f.clone();
    let mut rm = Some((doc_key(61000), vec![]));
    next.append(&root, 2, &mut vec![], || Ok(rm.take()))?;
    let crc = next.save_with(&root, 2, Some(&f), 0, None)?.0;
    let recovered = Forward::load_with(&root, 2, crc, true)?;
    assert_eq!(recovered.chain.get().unwrap()[1].1, 16);
    assert_eq!(recovered.get(61000)?, None);
    assert_eq!(recovered.get(61004)?, Some(1u64.to_le_bytes().to_vec()));
    let mut compact = next.clone();
    let mut del = (61004..93000).step_by(4).map(|i| (doc_key(i), vec![]));
    compact.append(&root, 3, &mut vec![], || Ok(del.next()))?;
    compact.collect_one(&root)?;
    let sum = compact.save_with(&root, 3, Some(&next), 0, None)?.0;
    assert_eq!(compact.chain.get().unwrap().len(), 1);
    let restored = Forward::load_with(&root, 3, sum, true)?;
    assert_eq!(restored.segments[0].rows, 2000);
    assert!(restored.segments[0].id > 3);
    assert_eq!(
        restored.direct(93000, hints[8000].1, &mut Frame::default())?,
        Some(8000u64.to_le_bytes().to_vec())
    );
    fs::write(bitmap(&root, 2), [0; 16]).map_err(from_io)?;
    assert!(Forward::load_with(&root, 2, crc, true).is_err());
    compact.retire(&next, &root);
    drop((f, next, recovered));
    assert!(path(&root, 1).exists());
    assert!(pin.get(61000)?.is_some());
    drop(pin);
    assert!(!path(&root, 1).exists());
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn descriptor_cap_survives_pinned_evictions() -> Result<()> {
    let root = super::super::super::super::tests::temp_store_dir("pins14");
    let mut f = Forward {
        managed: true,
        ..Forward::hinted()
    };
    for i in 0..160u64 {
        let mut row = Some((doc_key(i), i.to_le_bytes().to_vec()));
        f.append(&root, i, &mut vec![], || Ok(row.take()))?;
    }
    let pinned = vec![f.clone(); 50];
    for i in 0..160u64 {
        assert_eq!(pinned[i as usize % 50].get(i)?, Some(i.to_le_bytes().to_vec()));
        assert!(registry().lock().unwrap().lru.len() <= 128);
    }
    assert_eq!(f.get(0)?, Some(0u64.to_le_bytes().to_vec()));
    // Force eviction, then verify that reopening a file with another ID fails.
    for i in 1..160 {
        f.get(i)?;
    }
    fs::copy(path(&root, 2), path(&root, 1)).map_err(from_io)?;
    assert!(f.get(0).is_err());
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn all_cached_descriptors_leased_allow_nested_read() -> Result<()> {
    // Other tests share this process-wide Clock. Isolate its entire footprint
    // before asserting occupancy between warming the slots and taking leases.
    if std::env::var_os("DOST_TEST_ISOLATED_CLOCK").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("all_cached_descriptors_leased_allow_nested_read")
            .env("DOST_TEST_ISOLATED_CLOCK", "1")
            .env_remove("FD64")
            .status()
            .unwrap();
        assert!(status.success());
        return Ok(());
    }
    let slots = lease_budget();
    let root = super::super::super::super::tests::temp_store_dir("pins-overflow15");
    let mut f = Forward {
        managed: true,
        ..Forward::hinted()
    };
    for i in 0..=slots as u64 {
        let mut row = Some((doc_key(i), i.to_le_bytes().to_vec()));
        f.append(&root, i, &mut vec![], || Ok(row.take()))?;
    }
    for i in 0..slots as u64 {
        assert_eq!(f.get(i)?, Some(i.to_le_bytes().to_vec()));
    }
    let leases: Vec<_> = f.segments[..slots]
        .iter()
        .map(|s| {
            let Handle::Pinned(pin) = &s.file else {
                panic!("managed handle")
            };
            pin.slot.file.read().unwrap()
        })
        .collect();
    assert!(leases.iter().all(|g| g.is_some()));
    // A nested 129th read must use a transient descriptor and return.
    assert_eq!(f.get(slots as u64)?, Some((slots as u64).to_le_bytes().to_vec()));
    assert!(registry().lock().unwrap().lru.len() <= slots);
    drop(leases);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn forward_directory_can_exceed_root_manifest_limit() -> Result<()> {
    let root = super::super::super::super::tests::temp_store_dir("forward-map15");
    let mut f = Forward {
        managed: true,
        ..Forward::hinted()
    };
    for i in 0..1200u64 {
        let mut row = Some((doc_key(i), i.to_le_bytes().to_vec()));
        f.append(&root, i, &mut vec![], || Ok(row.take()))?;
    }
    let crc = f.save(&root, 1200)?;
    assert!(fs::metadata(meta(&root, 1200)).map_err(from_io)?.len() > 65536);
    let reopened = Forward::load_with(&root, 1200, crc, true)?;
    assert_eq!(reopened.get(1199)?, Some(1199u64.to_le_bytes().to_vec()));
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn weighted_gc_skew_and_pins() -> Result<()> {
    let root = super::super::super::super::tests::temp_store_dir("bytes17");
    let mut f = Forward {
        managed: true,
        ..Forward::hinted()
    };
    for i in 0..3 {
        let mut rows = (0..3).map(|j| (doc_key(i * 3 + j), vec![1; if j == 0 { 4096 } else { 8 }]));
        f.append(&root, i, &mut vec![], || Ok(rows.next()))?;
    }
    let pin = f.clone();
    for _ in 0..2 {
        let mut del = (0..3).map(|i| (doc_key(i * 3), vec![]));
        f.append(&root, 4, &mut vec![], || Ok(del.next()))?;
    }
    assert_eq!(f.collect(&root, 2, true)?, 2);
    assert_eq!(f.collect(&root, 2, true)?, 1);
    assert_eq!(f.collect(&root, 2, true)?, 0);
    assert_eq!(pin.get(0)?.unwrap().len(), 4096);
    assert_eq!(f.get(0)?, None);
    assert_eq!(f.get(1)?, Some(vec![1; 8]));
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

impl Forward {
    // Ranges must remain disjoint: coalesce only contiguous inputs.
    fn pack_victims(&mut self, root: &Path, limit: usize) -> Result<usize> {
        if limit == 0 {
            return Ok(0);
        }
        let (p, l) = self.totals();
        let pressure = u128::from(p) * 5 > u128::from(l) * 8;
        let normal = 50u128;
        #[cfg(test)]
        let normal = if std::env::var_os("GC55").is_some() { 55 } else { normal };
        let victim = |s: &Arc<Segment>| -> Result<bool> {
            let n = u128::from(*self.live_bytes.get(&s.id).ok_or_else(bad)?);
            let size = u128::from(s.groups[0].at);
            Ok(if pressure {
                n * 8 < size * 5
            } else {
                n * 100 < normal * size
            })
        };
        let mut best = 0..0;
        let mut start = 0;
        for (i, s) in self.segments.iter().enumerate() {
            if !victim(s)? {
                start = i + 1;
                continue;
            }
            if i + 1 - start > best.len() {
                best = start..i + 1;
            }
            if best.len() == limit {
                break;
            }
        }
        if best.is_empty() {
            return Ok(0);
        }
        let parts = &self.segments[best.clone()];
        let expected = parts.iter().map(|s| self.live_bytes[&s.id]).sum::<u64>();
        let lo = parts[0].groups[0].first;
        let hi = parts.last().ok_or_else(bad)?.last;
        let mut offsets = self
            .bits
            .range((lo >> 16)..=(hi >> 16))
            .flat_map(|(&k, v)| {
                v.words().into_iter().enumerate().flat_map(move |(j, mut word)| {
                    std::iter::from_fn(move || {
                        if word == 0 {
                            return None;
                        }
                        let x = (k << 16) + (j * 64) as u64 + word.trailing_zeros() as u64;
                        word &= word - 1;
                        Some(x)
                    })
                })
            })
            .filter(|o| *o >= lo && *o <= hi)
            .peekable();
        let mut out = Forward {
            managed: true,
            hinted: true,
            accounted: true,
            used: self.used
                - parts
                    .iter()
                    .map(|s| s.hot.as_ref().map_or(0, |v| v.len()))
                    .sum::<usize>(),
            ..Default::default()
        };
        let mut frame = Frame::default();
        while offsets.peek().is_some() {
            let mut size = 0;
            out.append(root, 0, &mut vec![], || {
                if size >= (9 << 19) {
                    return Ok(None);
                }
                let Some(o) = offsets.next() else { return Ok(None) };
                let v = self.read(o, &mut frame)?.ok_or_else(bad)?;
                size += v.len() + 16;
                Ok(Some((doc_key(o), v)))
            })?;
        }
        if out.totals().1 != expected {
            return Err(bad());
        }
        for part in parts {
            self.live_bytes.remove(&part.id);
        }
        self.live_bytes.extend(out.live_bytes);
        self.used = out.used;
        let n = best.len();
        self.segments.splice(best, out.segments);
        Ok(n)
    }
}

#[test]
fn packed_victims_preserve_pinned_forward() -> Result<()> {
    let root = std::env::temp_dir().join(format!("d-packed-{}", std::process::id()));
    dostoevsky_core::goos::mkdir_all(&root).map_err(from_io)?;
    let mut f = Forward {
        managed: true,
        hinted: true,
        accounted: true,
        ..Default::default()
    };
    for j in 0..4 {
        let mut rows = (j * 5..j * 5 + 5).map(|off| (doc_key(off), vec![7; 32]));
        f.append(&root, 0, &mut vec![], || Ok(rows.next()))?;
    }
    let pinned = f.clone();
    let mut drops = (0..20)
        .filter(|n| n % 5 != 0)
        .map(|n| (doc_key(n), 48u32.to_le_bytes().to_vec()));
    f.append(&root, 0, &mut vec![], || Ok(drops.next()))?;
    assert_eq!(f.collect(&root, 4, true)?, 4);
    assert_eq!(f.segments.len(), 1);
    assert_eq!(pinned.segments.len(), 4);
    assert_eq!(pinned.get(1)?, Some(vec![7; 32]));
    assert_eq!(f.get(1)?, None);
    assert_eq!(f.totals(), (192, 192));
    for i in 0..4 {
        assert_eq!(f.get(5 * i)?, Some(vec![7; 32]));
    }
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
