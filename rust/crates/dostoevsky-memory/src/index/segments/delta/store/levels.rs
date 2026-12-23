//! Key images only. L0 files overlap. L1 and L2 are individually disjoint.
//! Input order is oldest first so an empty high-water image wins on ties.
use super::*;
#[derive(Clone)]
struct Table {
    run: Arc<Run>,
    low: Vec<u8>,
    high: Vec<u8>,
    bytes: u64,
}
#[derive(Clone)]
pub(in super::super) struct Levels {
    pub(in super::super) split: bool,
    serial: u64,
    tiers: [Vec<Table>; 3],
    target: u64,
}
impl Default for Levels {
    fn default() -> Self {
        Self {
            serial: 0,
            split: false,
            tiers: Default::default(),
            target: 16 << 20,
        }
    }
}
fn covers(t: &Table, k: &[u8]) -> bool {
    t.low.as_slice() <= k && k <= t.high.as_slice()
}
fn overlaps(tables: &[Table], low: &[u8], high: &[u8]) -> std::ops::Range<usize> {
    tables.partition_point(|t| t.high.as_slice() < low)..tables.partition_point(|t| t.low.as_slice() <= high)
}
fn total(ts: &[Table]) -> u64 {
    ts.iter().map(|t| t.bytes).sum()
}
impl Levels {
    fn trigger(&self) -> usize {
        #[cfg(test)]
        if self.split && std::env::var_os("EARLY_KEYS").is_some() {
            return 4;
        }
        FAN
    }
    pub(in super::super) fn resolve(&self, keys: &[Vec<u8>], out: &mut FoldMap<Vec<u8>, Vec<u8>>) -> Result<()> {
        let mut pending: Vec<_> = keys.iter().filter(|k| k.first() == Some(&b'k')).collect();
        for t in self.tiers[0].iter().rev() {
            if pending.is_empty() {
                return Ok(());
            }
            let mut cur = t.run.ordered();
            let mut rest = Vec::with_capacity(pending.len());
            for k in pending {
                if covers(t, k) {
                    if let Some(v) = cur.find(k)? {
                        out.insert(k.clone(), v);
                        continue;
                    }
                }
                rest.push(k)
            }
            pending = rest
        }
        for tables in &self.tiers[1..] {
            let mut rest = Vec::new();
            let mut cur = None;
            let mut prev = usize::MAX;
            for k in pending {
                let i = tables.partition_point(|t| t.high.as_slice() < k.as_slice());
                if let Some(t) = tables.get(i).filter(|t| covers(t, k)) {
                    if i != prev {
                        cur = Some(t.run.ordered());
                        prev = i
                    }
                    if let Some(v) = cur.as_mut().ok_or_else(bad)?.find(k)? {
                        out.insert(k.clone(), v);
                        continue;
                    }
                }
                rest.push(k)
            }
            pending = rest;
        }
        Ok(())
    }
    fn build(
        &mut self,
        root: &Path,
        cache: &Arc<Mutex<Cache>>,
        level: usize,
        mut input: impl FnMut() -> Result<Option<Pair>>,
    ) -> Result<Vec<Table>> {
        let mut output = vec![];
        let mut row = input()?;
        let dir = root.join("key-levels");
        dostoevsky_core::goos::mkdir_all(&dir).map_err(from_io)?;
        while row.is_some() {
            // A process kill after output installation can leave newer IDs
            // outside the durable version. Never overwrite those inodes.
            while path(&dir, self.serial.checked_add(1).ok_or_else(limit)?)
                .try_exists()
                .map_err(from_io)?
            {
                self.serial += 1;
            }
            let mut scratch = LiveCut {
                serial: self.serial,
                cache: cache.clone(),
                ..LiveCut::default()
            };
            let low = row.as_ref().unwrap().0.clone();
            let mut high = vec![];
            let mut size = 0u64;
            let mut seen = 0;
            let mut overlap = 0;
            let grandparents = &self.tiers[2];
            let mut idx = grandparents.partition_point(|t| t.high < low);
            scratch.write_run(&dir, level as u8, if level == 0 { 32768 } else { 0 }, || {
                let Some((k, v)) = &row else { return Ok(None) };
                let charge = (k.len() + v.len() + 8) as u64;
                if seen > 0 && size + charge > self.target {
                    return Ok(None);
                }
                if level == 1 {
                    while idx < grandparents.len() && grandparents[idx].low <= *k {
                        overlap += grandparents[idx].bytes;
                        if overlap > 10 * self.target && seen > 0 {
                            return Ok(None);
                        }
                        idx += 1
                    }
                }
                high.clone_from(k);
                size += charge;
                seen += 1;
                Ok(std::mem::replace(&mut row, input()?))
            })?;
            self.serial = scratch.serial;
            let run = scratch.runs.pop().ok_or_else(bad)?;
            let bytes = run.file.byte_len().map_err(from_io)?;
            #[cfg(test)]
            KEY_BYTES.fetch_add(bytes, Ordering::Relaxed);
            output.push(Table { run, low, high, bytes });
        }
        Ok(output)
    }
    pub(super) fn append(
        &mut self,
        root: &Path,
        cache: &Arc<Mutex<Cache>>,
        input: impl FnMut() -> Result<Option<Pair>>,
    ) -> Result<()> {
        let before = self.serial;
        #[cfg(test)]
        let build_started = Instant::now();
        let new = self.build(root, cache, 0, input)?;
        #[cfg(test)]
        super::BUILD_NS.fetch_add(build_started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.tiers[0].extend(new);
        if self.split {
            return Ok(());
        }
        #[cfg(test)]
        if pipeline::DEFER_LEVELS.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.compact(root, cache, before)
    }
    pub(super) fn compact(&mut self, root: &Path, cache: &Arc<Mutex<Cache>>, before: u64) -> Result<()> {
        if self.tiers[0].len() < self.trigger() {
            return Ok(());
        }
        #[cfg(test)]
        let merge_started = Instant::now();
        let l0 = std::mem::take(&mut self.tiers[0]);
        let lo = l0.iter().map(|t| &t.low).min().unwrap();
        let hi = l0.iter().map(|t| &t.high).max().unwrap();
        let span = overlaps(&self.tiers[1], lo, hi);
        let mut removed: Vec<_> = self.tiers[1].drain(span.clone()).collect();
        removed.extend(l0);
        let merged = self.combine(root, cache, 1, &removed)?;
        self.tiers[1].splice(span.start..span.start, merged);
        while total(&self.tiers[1]) > self.target * 2 {
            let t = self.tiers[1].remove(0);
            let span = overlaps(&self.tiers[2], &t.low, &t.high);
            let mut inputs: Vec<_> = self.tiers[2].drain(span.clone()).collect();
            inputs.push(t);
            let merged = self.combine(root, cache, 2, &inputs)?;
            self.tiers[2].splice(span.start..span.start, merged);
            removed.extend(inputs)
        }
        // Intermediate files never present in a previous cut.
        for t in removed {
            if t.run.id > before {
                t.run.retired.store(true, Ordering::Release)
            }
        }
        #[cfg(test)]
        super::LEVEL_MERGE_NS.fetch_add(merge_started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        Ok(())
    }
    #[cfg(test)]
    pub(in super::super) fn compact_deferred(&mut self, root: &Path, cache: &Arc<Mutex<Cache>>) -> Result<bool> {
        if self.tiers[0].len() < self.trigger() {
            return Ok(false);
        }
        self.compact(root, cache, self.serial)?;
        Ok(true)
    }
    fn combine(
        &mut self,
        root: &Path,
        cache: &Arc<Mutex<Cache>>,
        level: usize,
        tables: &[Table],
    ) -> Result<Vec<Table>> {
        let runs: Vec<_> = tables.iter().map(|t| t.run.clone()).collect();
        let mut merge = Merge::new(&runs)?;
        self.build(root, cache, level, || merge.read())
    }
    pub(super) fn retire(&self, old: &Self) {
        let keep: BTreeSet<_> = self.tiers.iter().flatten().map(|t| t.run.id).collect();
        for t in old.tiers.iter().flatten() {
            if !keep.contains(&t.run.id) {
                t.run.retired.store(true, Ordering::Release)
            }
        }
    }
    pub(super) fn encode(&self, b: &mut Vec<u8>) {
        write_u64(b, self.serial);
        for tables in &self.tiers {
            write_u32(b, tables.len() as u32);
            for t in tables {
                let r = &t.run;
                for v in [r.id, r.rows, t.bytes, r.meta_len] {
                    write_u64(b, v)
                }
                write_u32(b, r.meta_crc);
                emit(b, &t.low);
                emit(b, &t.high)
            }
        }
    }
    #[cfg(test)]
    pub(super) fn load(root: &Path, c: &mut Cursor<'_>, cache: &Arc<Mutex<Cache>>) -> Result<Self> {
        Self::load_source(root, c, cache, &Source::default())
    }
    pub(super) fn load_source(
        root: &Path,
        c: &mut Cursor<'_>,
        cache: &Arc<Mutex<Cache>>,
        source: &Source<'_>,
    ) -> Result<Self> {
        let mut out = Self {
            serial: c.u64().ok_or_else(bad)?,
            ..Self::default()
        };
        let dir = root.join("key-levels");
        let mut ids = BTreeSet::new();
        for (level, tables) in out.tiers.iter_mut().enumerate() {
            for _ in 0..c.u32().ok_or_else(bad)? {
                let id = c.u64().ok_or_else(bad)?;
                let rows = c.u64().ok_or_else(bad)?;
                let bytes = c.u64().ok_or_else(bad)?;
                let meta_len = c.u64().ok_or_else(bad)?;
                let meta_crc = c.u32().ok_or_else(bad)?;
                let low = blob(c).ok_or_else(bad)?;
                let high = blob(c).ok_or_else(bad)?;
                if id == 0
                    || id > out.serial
                    || !ids.insert(id)
                    || low > high
                    || low.first() != Some(&b'k')
                    || high.first() != Some(&b'k')
                    || level > 0 && tables.last().is_some_and(|t| t.high >= low)
                {
                    return Err(bad());
                }
                let p = path(&dir, id);
                let file = Arc::new(source.table(&p, &[])?);
                #[cfg(all(test, target_os = "linux", target_pointer_width = "64"))]
                if let Input::Native(f) = &*file {
                    pipeline::random_advice(f).map_err(from_io)?;
                }
                if file.byte_len().map_err(from_io)? != bytes {
                    return Err(bad());
                }
                let start = bytes.checked_sub(meta_len).ok_or_else(bad)?;
                io_class!(1);
                let fences = Directory::open(&dir, source, &p, &file, (start, meta_len, meta_crc), cache.clone())?;
                let run = Arc::new(Run {
                    certificate: None,
                    id,
                    level: level as u8,
                    rows,
                    meta_len,
                    meta_crc,
                    path: p,
                    file,
                    fences,
                    #[cfg(test)]
                    fixed: None,
                    filter: Mutex::default(),
                    retired: AtomicBool::new(false),
                    indexed: true,
                    framed: false,
                });
                tables.push(Table { run, low, high, bytes })
            }
        }
        Ok(out)
    }
    #[cfg(test)]
    pub(in super::super) fn stats(&self) -> [(usize, u64); 3] {
        self.tiers.each_ref().map(|t| (t.len(), total(t)))
    }
}
#[cfg(test)]
pub(in super::super) static KEY_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[test]
fn deferred_key_compaction_preserves_pinned_and_reopened_views() -> Result<()> {
    use super::super::super::super::tests::temp_store_dir;
    let root = temp_store_dir("deferred15");
    let cache = Arc::default();
    let mut levels = Levels::default();
    for i in 0..8u8 {
        let mut rows = Some((vec![b'k', i], vec![i + 1]));
        let files = levels.build(&root, &cache, 0, || Ok(rows.take()))?;
        levels.tiers[0].extend(files);
    }
    let pinned = levels.clone();
    assert!(levels.compact_deferred(&root, &cache)?);
    let keys: Vec<_> = (0..8u8).map(|i| vec![b'k', i]).collect();
    let mut old = FoldMap::new();
    let mut new = FoldMap::new();
    pinned.resolve(&keys, &mut old)?;
    levels.resolve(&keys, &mut new)?;
    assert_eq!(old, new);
    assert_eq!(new.len(), 8);
    let mut bytes = vec![];
    levels.encode(&mut bytes);
    let recovered = Levels::load(&root, &mut Cursor::new(&bytes), &cache)?;
    let mut after = FoldMap::new();
    recovered.resolve(&keys, &mut after)?;
    assert_eq!(new, after);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn sparse_output_cuts_before_crossing_grandparent_budget() -> Result<()> {
    use super::super::super::super::tests::temp_store_dir;
    let root = temp_store_dir("range12");
    let cache = Arc::default();
    let mut l = Levels {
        target: 256,
        ..Levels::default()
    };
    let mut rows = (0..60u8).map(|i| (vec![b'k', i], vec![i; 200]));
    l.tiers[2] = l.build(&root, &cache, 2, || Ok(rows.next()))?;
    assert_eq!(l.tiers[2].len(), 60);
    let mut wide = [0, 59].into_iter().map(|i| (vec![b'k', i], vec![i]));
    let two = l.build(&root, &cache, 1, || Ok(wide.next()))?;
    assert_eq!(two.len(), 2);
    for t in &two {
        assert!(total(&l.tiers[2][overlaps(&l.tiers[2], &t.low, &t.high)]) <= 10 * l.target)
    }
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

// The buffered writer is the only committer. A worker owns a private
// namespace, never the active root. Late L0 appends may extend its inputs.
pub(in super::super) struct KeyEdit {
    base: Arc<Levels>,
    output: Levels,
}
pub(in super::super) type KeyJob = std::thread::JoinHandle<Result<KeyEdit>>;
impl Levels {
    pub(in super::super) fn pressure(&self) -> bool {
        self.tiers[0].len() >= 2 * FAN
    }
    pub(in super::super) fn schedule(
        self: &Arc<Self>,
        root: &Path,
        cache: Arc<Mutex<Cache>>,
    ) -> Result<Option<KeyJob>> {
        if !self.split || self.tiers[0].len() < self.trigger() {
            return Ok(None);
        }
        let stage = root.join("key-stage");
        let base = self.clone();
        Ok(Some(
            std::thread::Builder::new()
                .name("live-key-merge".into())
                .spawn(move || {
                    #[cfg(feature = "lab-heap")]
                    let _tag = crate::heap4213::enter(6);
                    let mut output = (*base).clone();
                    output.compact(&stage, &cache, base.serial)?;
                    Ok(KeyEdit { base, output })
                })
                .map_err(from_io)?,
        ))
    }
}
impl KeyEdit {
    pub(in super::super) fn apply(mut self, root: &Path, current: &Levels) -> Result<Levels> {
        let n = self.base.tiers[0].len();
        for (level, (base, now)) in self.base.tiers.iter().zip(&current.tiers).enumerate() {
            if now.len() < base.len()
                || (level > 0 && now.len() != base.len())
                || !base.iter().zip(now).all(|(a, b)| Arc::ptr_eq(&a.run, &b.run))
            {
                return Err(bad());
            }
        }
        let out = &mut self.output;
        out.tiers[0].extend_from_slice(&current.tiers[0][n..]);
        out.serial = current.serial;
        let dir = root.join("key-levels");
        for tier in &mut out.tiers[1..] {
            if tier.windows(2).any(|p| p[0].high >= p[1].low) {
                return Err(bad());
            }
            for t in tier {
                if t.run.id <= self.base.serial {
                    continue;
                }
                let r = Arc::get_mut(&mut t.run).ok_or_else(bad)?;
                // Never replace a pre-crash orphan or a pinned file. An exclusive move
                // installs the staged inode under a fresh, exclusive name.
                loop {
                    out.serial = out.serial.checked_add(1).ok_or_else(limit)?;
                    let dest = path(&dir, out.serial);
                    match install(&r.path, &dest) {
                        Ok(()) => {
                            r.path = dest;
                            r.id = out.serial;
                            break;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                        Err(e) => return Err(from_io(e)),
                    }
                }
            }
        }
        File::open(dir).and_then(|f| f.sync_all()).map_err(from_io)?;
        Ok(self.output)
    }
}

#[test]
fn staged_edit_checks_base_and_preserves_newer_l0() -> Result<()> {
    use super::super::super::super::tests::temp_store_dir;
    let root = temp_store_dir("stage17");
    let cache = Arc::default();
    let mut l = Levels {
        split: true,
        ..Default::default()
    };
    let k = vec![b'k', 1];
    for i in 1..=8 {
        let mut r = Some((k.clone(), vec![i]));
        l.append(&root, &cache, || Ok(r.take()))?;
    }
    let base = Arc::new(l.clone());
    let edit = base.schedule(&root, cache.clone())?.unwrap().join().unwrap()?;
    let mut r = Some((k.clone(), vec![9]));
    l.append(&root, &cache, || Ok(r.take()))?;
    let orphan = path(&root.join("key-levels"), l.serial + 1);
    fs::write(&orphan, b"orphan").unwrap();
    let after = edit.apply(&root, &l)?;
    assert_eq!(fs::read(orphan).unwrap(), b"orphan");
    assert_eq!(after.tiers[0].len(), 1);
    for (image, value) in [(&*base, 8), (&after, 9)] {
        let mut found = FoldMap::new();
        image.resolve(std::slice::from_ref(&k), &mut found)?;
        assert_eq!(found[&k], vec![value]);
    }
    let stale = base.schedule(&root, cache.clone())?.unwrap().join().unwrap()?;
    assert!(stale.apply(&root, &after).is_err());
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

pub(in super::super) fn sweep_stage(root: &Path) -> Result<()> {
    let dir = root.join("key-stage").join("key-levels");
    if !dir.try_exists().map_err(from_io)? {
        return Ok(());
    }
    for entry in dostoevsky_core::goos::read_dir(&dir).map_err(|e| from_io(std::io::Error::from(e)))? {
        let name = entry.name.clone();
        let Some(s) = name
            .to_str()
            .and_then(|n| n.strip_prefix("view-"))
            .and_then(|n| n.strip_suffix(".kv").or_else(|| n.strip_suffix(".staging")))
        else {
            continue;
        };
        if s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()) && entry.is_regular(&dir).map_err(from_io)? {
            fs::remove_file(dir.join(&entry.name)).map_err(from_io)?;
        }
    }
    Ok(())
}
fn install(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(feature = "experimental-v42")]
    if pages::protected(src) {
        return pages::install26(src, dst);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        unsafe extern "C" {
            fn renameat2(a: i32, b: *const std::ffi::c_char, c: i32, d: *const std::ffi::c_char, flags: u32) -> i32;
        }
        let from = CString::new(src.as_os_str().as_bytes())?;
        let to = CString::new(dst.as_os_str().as_bytes())?;
        // Both C strings remain alive. AT_FDCWD with RENAME_NOREPLACE.
        if unsafe { renameat2(-100, from.as_ptr(), -100, to.as_ptr(), 1) } == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if !matches!(e.raw_os_error(), Some(38 | 22 | 95)) {
            return Err(e);
        }
    }
    fs::hard_link(src, dst)?;
    fs::remove_file(src)
}

#[test]
fn exclusive_stage_sweep_and_l0_collision() -> Result<()> {
    use super::super::super::super::tests::temp_store_dir;
    let root = temp_store_dir("orphan18");
    let dir = root.join("key-levels");
    let stage = root.join("key-stage").join("key-levels");
    for d in [&dir, &stage] {
        dostoevsky_core::goos::mkdir_all(d).map_err(from_io)?;
        fs::write(path(d, 1), b"orphan").unwrap();
    }
    fs::write(stage.join("keep"), b"keep").unwrap();
    sweep_stage(&root)?;
    assert!(!path(&stage, 1).exists());
    assert!(stage.join("keep").exists());
    let mut row = Some((vec![b'k', 1], vec![1]));
    let mut levels = Levels::default();
    levels.append(&root, &Arc::default(), || Ok(row.take()))?;
    assert_eq!(levels.serial, 2);
    assert_eq!(fs::read(path(&dir, 1)).unwrap(), b"orphan");
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn independently_verified_key_leaves_reject_damage() -> Result<()> {
    use super::super::super::super::tests::temp_store_dir;
    use std::os::unix::fs::FileExt;
    let root = temp_store_dir("key24");
    let mut levels = Levels::default();
    let cache = Arc::default();
    let mut input = (0u32..1000).map(|i| (format!("k{i:08}").into_bytes(), i.to_le_bytes().to_vec()));
    levels.tiers[0] = levels.build(&root, &cache, 0, || Ok(input.next()))?;
    let run = &levels.tiers[0][0].run;
    let mut keys = vec![];
    for i in 0..4 {
        let (_, at, len, _) = run.fences.get(&run.file, i)?.ok_or_else(bad)?;
        if std::env::var_os("SUB24").is_some() {
            assert!(len <= 1024)
        }
        let mut raw = vec![0; len];
        run.file.read_exact_at(&mut raw, at).map_err(from_io)?;
        keys.push(blob(&mut Cursor::new(&raw)).ok_or_else(bad)?);
    }
    let mut out = FoldMap::new();
    levels.resolve(&keys, &mut out)?;
    assert_eq!(out.len(), 4);
    let (_, at, _, _) = run.fences.get(&run.file, 2)?.ok_or_else(bad)?;
    let file = fs::OpenOptions::new().write(true).open(&run.path).map_err(from_io)?;
    file.write_all_at(&[0xff], at).map_err(from_io)?;
    assert!(levels.resolve(&keys[2..3], &mut FoldMap::new()).is_err());
    levels.resolve(&keys[3..4], &mut FoldMap::new())?;
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
impl Levels {
    pub(in super::super) fn verify_tables(&self) -> Result<()> {
        for t in self.tiers.iter().flatten() {
            let mut scan = t.run.scan(&[]);
            while scan.read()?.is_some() {}
        }
        Ok(())
    }
}

#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
impl Levels {
    pub(in super::super) fn export_paths(&self, out: &mut Vec<PathBuf>) {
        out.extend(self.tiers.iter().flatten().map(|t| t.run.path.clone()));
    }
}
