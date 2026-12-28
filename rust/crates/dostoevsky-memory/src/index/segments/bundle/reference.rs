//! Portable logical references. Caller selects a trusted receiving store.
use super::*;
use crate::SnapshotPin;

struct Target<'a> {
    name: &'a str,
    head: &'a Snapshot,
    live: Option<&'a delta::LiveCut>,
    open: &'a dyn Fn(u64) -> Result<Input>,
    anchor: &'a dyn Fn(u64) -> Result<[u8; 48]>,
}
type RecordAt = (String, Vec<u8>);

impl Target<'_> {
    // Walk a range beginning on a stride boundary. Validate every record before use.
    fn walk(
        &self,
        start: u64,
        end: u64,
        mut visit: impl FnMut(u64, u64, u64, &Snapshot, &str, &[u8]) -> Result<()>,
    ) -> Result<Snapshot> {
        require(end <= self.head.count && start <= end)?;
        let mut h = Snapshot::default();
        let (mut seg, mut at) = (1, 16);
        if start != 0 {
            let row = (self.anchor)(start / 64)?;
            seg = num(&row[..8]);
            at = num(&row[8..16]);
            h.count = start;
            h.chain.copy_from_slice(&row[16..]);
        }
        let mut buf = vec![];
        while h.count < end {
            let input = (self.open)(seg)?;
            let size = input.byte_len().map_err(from_io)?;
            let mut left = size.checked_sub(at).ok_or_else(bad)?;
            let mut f = BufReader::with_capacity(16384, input.cursor(at).map_err(from_io)?);
            while left > 0 && h.count < end {
                let pos = size - left;
                let (kind, v) = journal::next(&mut f, &mut left, &mut buf)?;
                if kind != dostoevsky_format::frame3::F3_RECORD {
                    continue;
                }
                let (r, key, id) = journal::check(v, h.count)?;
                visit(h.count, seg, pos, &h, id, r.value)?;
                h.apply(h.count, key, id, r.value);
            }
            at = 16;
            seg = seg.checked_add(1).ok_or_else(bad)?;
        }
        Ok(h)
    }
    fn record(&self, i: u64) -> Result<RecordAt> {
        require(i < self.head.count)?;
        let mut found = None;
        self.walk(i / 64 * 64, i + 1, |j, _, _, _, id, value| {
            if i == j {
                found = Some((id.to_owned(), stored_content(value).ok_or_else(bad)?.1.to_vec()));
            }
            Ok(())
        })?;
        found.ok_or_else(bad)
    }
    fn mint(&self, i: u64) -> Result<String> {
        require(
            !self.name.is_empty()
                && self.name.len() <= 128
                && self
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
        )?;
        let (id, _) = self.record(i)?;
        let hash = producer_parts(&id).ok_or_else(bad)?.2;
        Ok(format!("dost://{}@{}/{}#{}", self.name, self.head.token(), i, hash))
    }
    fn inspect(&self, uri: &str) -> Result<UriInspection> {
        let (cut, rest) = uri
            .strip_prefix(&format!("dost://{}@", self.name))
            .and_then(|s| s.split_once('/'))
            .ok_or_else(bad)?;
        let issue = SnapshotPin::parse(cut)?;
        let (o, digest) = rest.split_once('#').ok_or_else(bad)?;
        let offset = o.parse::<u64>().map_err(|_| bad())?;
        require(o == offset.to_string() && offset < issue.count && issue.count <= self.head.count)?;
        let actual = if issue.count == self.head.count {
            self.head.token()
        } else {
            self.walk(issue.count / 64 * 64, issue.count, |_, _, _, _, _, _| Ok(()))?
                .token()
        };
        if actual != cut {
            return Err(invalid("divergent journal prefix"));
        }
        let (producer, body) = self.record(offset)?;
        let (_, key, hash, order) = producer_parts(&producer).ok_or_else(bad)?;
        require(hash == digest)?;
        let (high_water, ids, cause) = self.live.ok_or_else(bad)?.inspect_key(key)?;
        require(high_water >= order)?;
        let state = match (ids.contains(&offset), ids.len()) {
            (true, 1) => FreshnessState::Current,
            (true, _) => FreshnessState::ConflictedTie,
            (false, 0) => match cause {
                Some(Some(i)) if i == offset => {
                    FreshnessState::DisplacedByState(extract_meta(&body).state_key.ok_or_else(bad)?)
                }
                Some(_) => FreshnessState::RetractedEmpty,
                None => self.empty(key, offset, &body)?,
            },
            (false, 1) => FreshnessState::Superseded,
            _ => FreshnessState::SupersededIntoTie,
        };
        let mut winners = Vec::with_capacity(ids.len());
        // Bind candidates through checked forward rows. The selected URI must
        // still be inspected against the journal before returning its body.
        for i in ids {
            let id = self.live.ok_or_else(bad)?.winner_producer(i)?;
            let (_, k, hash, n) = producer_parts(&id).ok_or_else(bad)?;
            require(i < self.head.count && key == k && n == high_water && (i != offset || id == producer))?;
            winners.push(Winner {
                offset: i,
                hash: hash.into(),
                uri: Some(format!("dost://{}@{}/{}#{}", self.name, self.head.token(), i, hash)),
            });
        }
        let mut owner_uri = None;
        if let FreshnessState::DisplacedByState(sk) = &state {
            let live = self.live.ok_or_else(bad)?;
            if let Some(i) = live.inspect_owner(sk)? {
                let (id, value) = self.record(i)?;
                let (_, k, hash, n) = producer_parts(&id).ok_or_else(bad)?;
                let (h, active, _) = live.inspect_key(k)?;
                require(
                    i > offset
                        && n == h
                        && active.contains(&i)
                        && extract_meta(&value).state_key.as_ref() == Some(sk)
                        && live.winner_producer(i)? == id,
                )?;
                owner_uri = Some(format!("dost://{}@{}/{}#{}", self.name, self.head.token(), i, hash));
            }
        }
        Ok(UriInspection {
            owner_uri,
            lineage: LineageMatch::VerifiedPrefix,
            checked_cut: self.head.token(),
            key: key.to_owned(),
            offset,
            order,
            high_water,
            body,
            state,
            winners,
        })
    }
    // Older images lack an empty cause. Preserve their scalar compatibility path.
    fn empty(&self, key: &str, offset: u64, body: &[u8]) -> Result<FreshnessState> {
        let Some(state) = extract_meta(body).state_key else {
            return Ok(FreshnessState::RetractedEmpty);
        };
        let mut high = 0;
        let mut winners = BTreeMap::new();
        let mut owners = BTreeMap::new();
        let mut displaced = false;
        let h = self.walk(0, self.head.count, |i, _, _, _, id, value| {
            let (_, k, _, order) = producer_parts(id).ok_or_else(bad)?;
            let meta = extract_meta(stored_content(value).ok_or_else(bad)?.1);
            if meta.supersedes_offset.is_some_and(|t| winners.remove(&t).is_some()) {
                displaced = false;
            }
            if let Some(s) = &meta.state_key {
                if let Some(t) = owners.remove(s) {
                    if winners.remove(&t).is_some() {
                        displaced = winners.is_empty() && t == offset && k != key;
                    }
                }
            }
            if k == key && order >= high {
                if order > high {
                    winners.clear();
                    owners.clear();
                    high = order;
                }
                winners.insert(i, ());
                displaced = false;
                if let Some(s) = meta.state_key {
                    owners.insert(s, i);
                }
            }
            Ok(())
        })?;
        require(h.token() == self.head.token() && winners.is_empty())?;
        Ok(if displaced {
            FreshnessState::DisplacedByState(state)
        } else {
            FreshnessState::RetractedEmpty
        })
    }
}

impl Mounted {
    fn indexed<T>(&self, f: impl FnOnce(&Target<'_>) -> Result<T>) -> Result<T> {
        let a = &self.a;
        require(journal::width(a)? == 48)?;
        let index = a.input("journal/positions.bin")?;
        f(&Target {
            name: &a.id,
            head: &a.head,
            live: Some(self.live_view()?),
            open: &|i| a.input(&journal::log(i)),
            anchor: &|i| {
                let mut row = [0; 48];
                index
                    .read_exact_at(&mut row, i.checked_mul(48).ok_or_else(bad)?)
                    .map_err(from_io)?;
                Ok(row)
            },
        })
    }
    pub fn logical_uri(&self, offset: u64) -> Result<String> {
        self.indexed(|t| t.mint(offset))
    }
    pub fn inspect_uri_indexed(&self, uri: &str) -> Result<UriInspection> {
        self.indexed(|t| t.inspect(uri))
    }
}
fn native<T>(
    dir: &Path,
    store: &str,
    live: &delta::LiveCut,
    write: bool,
    f: impl FnOnce(&Target<'_>) -> Result<T>,
) -> Result<T> {
    native_head(dir, store, live.bundle_head(), Some(live), write, f)
}
fn native_head<T>(
    dir: &Path,
    store: &str,
    head: &Snapshot,
    live: Option<&delta::LiveCut>,
    write: bool,
    f: impl FnOnce(&Target<'_>) -> Result<T>,
) -> Result<T> {
    require(head.count > 0)?;
    let anchor_start = Instant::now();
    let pages = anchors::Pages::open(dir, write)?;
    let target = Target {
        name: store,
        head,
        live,
        open: &|i| file(&dir.join(&journal::log(i)[8..])).map(Input::Native),
        anchor: &|i| pages.get(i),
    };
    let size = head.count.div_ceil(64);
    require(if write {
        pages.count <= size
    } else {
        pages.count >= size
    })?;
    let start = pages.count.min(size).saturating_sub(1) * 64;
    let mut extra = if pages.count < size {
        Some(pages.writer()?)
    } else {
        None
    };
    let h = target.walk(start, head.count, |i, seg, pos, h, _, _| {
        if i % 64 == 0 && i / 64 >= pages.count {
            let mut row = [0; 48];
            row[..8].copy_from_slice(&seg.to_le_bytes());
            row[8..16].copy_from_slice(&pos.to_le_bytes());
            row[16..].copy_from_slice(&h.chain);
            extra.as_mut().ok_or_else(bad)?.push(row)?;
        }
        Ok(())
    })?;
    require(h.token() == head.token())?;
    let extended = extra.is_some();
    if let Some(extra) = extra {
        extra.finish()?;
    }
    let anchor = anchor_start.elapsed();
    let mint = Instant::now();
    let result = f(&target);
    if write && std::env::var_os("DOST_PROFILE").is_some() {
        eprintln!(
            "anchor_extended={extended} anchor_ms={:.3} mint_ms={:.3}",
            anchor.as_secs_f64() * 1000.,
            mint.elapsed().as_secs_f64() * 1000.
        );
    }
    result
}
/// Reads the most recently flushed native projection. Refuse a moving manifest.
pub struct NativeView {
    dir: PathBuf,
    root: PathBuf,
    visible: Option<[u8; 64]>,
    generation: File,
    delta: [u8; 64],
    live: delta::LiveCut,
}
impl NativeView {
    pub fn open(dir: &Path) -> Result<Self> {
        let root = dir.join(".dostoevsky-memory/segments-v1");
        let path = root.join("DELTA");
        for _ in 0..2 {
            let generation = file(&path)?;
            let mut delta = [0; 64];
            generation.read_exact_at(&mut delta, 0).map_err(from_io)?;
            require(&delta[..8] == b"DLIVE016")?;
            let visible = marker(&root)?;
            let live = delta::LiveCut::load_source(
                &root,
                &Source {
                    defer: true,
                    ..Source::default()
                },
            );
            let live = live.and_then(|cut| replay_visible(dir, cut, visible));
            if Self::matches(&generation, &path, &delta) && visible == marker(&root)? {
                return Ok(Self {
                    dir: dir.into(),
                    root,
                    delta,
                    visible,
                    generation,
                    live: live?,
                });
            }
        }
        Err(invalid("moving native cut, retry"))
    }
    // Keep the generation descriptor open so an unlinked inode cannot be reused.
    fn matches(generation: &File, path: &Path, delta: &[u8; 64]) -> bool {
        let Ok(f) = file(path) else { return false };
        let (Ok(a), Ok(b)) = (generation.metadata(), f.metadata()) else {
            return false;
        };
        let mut now = [0; 64];
        a.dev() == b.dev()
            && a.ino() == b.ino()
            && b.len() == 64
            && f.read_exact_at(&mut now, 0).is_ok()
            && &now == delta
    }
    pub fn current_at(&self, dir: &Path) -> bool {
        self.dir == dir
            && marker(&self.root).is_ok_and(|m| m == self.visible)
            && Self::matches(&self.generation, &self.root.join("DELTA"), &self.delta)
    }
    fn checked<T>(&self, v: T) -> Result<T> {
        require(self.current_at(&self.dir))?;
        Ok(v)
    }
    pub fn inspect(&self, name: &str, uri: &str) -> Result<UriInspection> {
        self.checked(native(&self.dir, name, &self.live, false, |t| t.inspect(uri))?)
    }
    pub fn search(&self, name: &str, q: &[&str], k: usize) -> Result<Vec<String>> {
        let hits = self.live.search(&Context::background(), q, "", k)?;
        self.checked(native(&self.dir, name, &self.live, false, |t| {
            hits.results
                .iter()
                .map(|r| t.mint(r.offset.try_into().map_err(|_| bad())?))
                .collect()
        })?)
    }
}
impl LiveStore {
    fn indexed<T>(&self, store: &str, f: impl FnOnce(&Target<'_>) -> Result<T>) -> Result<T> {
        let _guard = self.anchors.lock().map_err(|_| bad())?;
        let live = self.writer.snapshot()?;
        native(&self.dir, store, &live, true, f)
    }
    pub fn logical_uri(&self, store: &str, offset: u64) -> Result<String> {
        self.indexed(store, |t| t.mint(offset))
    }
    pub fn inspect_uri_indexed(&self, store: &str, uri: &str) -> Result<UriInspection> {
        self.indexed(store, |t| t.inspect(uri))
    }
}

#[test]
fn indexed_reference_differential() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("v32-ref");
    let mut w = LiveStore::open(&dir.join("store"))?;
    let mut refs = vec![];
    let mut seed = 529u64;
    for i in 0..144u64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let (key, n, body) = match i {
            0 => ("task".into(), 99, "approval".into()),
            1 => ("task".into(), 5, "---\nstate_key: shared\n---\nloser".into()),
            2 => ("other".into(), 1, "---\nstate_key: shared\n---\nother".into()),
            3 => ("task".into(), 1, "---\nsupersedes_offset: 0\n---\nwithdraw".into()),
            4 => ("first".into(), 2, "---\nstate_key: move\n---\nfirst".into()),
            5 => ("second".into(), 2, "---\nstate_key: move\n---\nsecond".into()),
            6..=8 => ("tie".into(), if i == 6 { 1 } else { 2 }, format!("tie {i}")),
            _ => {
                let mut meta = String::new();
                if seed & 2 != 0 {
                    meta.push_str(&format!("state_key: s{}\n", seed / 8 % 5));
                }
                if i > 10 && seed & 4 != 0 {
                    meta.push_str(&format!("supersedes_offset: {}\n", 9 + (seed >> 20) % (i - 9)));
                }
                (
                    format!("task{}", (seed >> 11) % 7),
                    1 + (seed >> 41) % 5,
                    format!("---\n{meta}---\nunique {i}"),
                )
            }
        };
        assert_eq!(w.put_auto(&key, body.as_bytes(), Some(n), "doc")?, i as i64);
        refs.push(w.logical_uri("team", i)?);
    }
    let active = refs
        .iter()
        .map(|u| w.inspect_uri_indexed("team", u))
        .collect::<Result<Vec<_>>>()?;
    let out = dir.join("test.dost");
    let pin = w.export(&out, "team", 1)?;
    let snap = SnapshotFile::open_readonly(&out, Some(&pin))?;
    snap.verify_all()?;
    let m = snap.mount()?;
    let ids = |x: &UriInspection| x.winners.iter().map(|v| v.offset).collect::<Vec<_>>();
    let mut states = std::collections::BTreeSet::new();
    for (i, u) in refs.iter().enumerate() {
        let old = format!("dost://team@{pin}/{}", u.rsplit('/').next().unwrap());
        let oracle = m.inspect_uri(&m, &old)?;
        states.insert(format!("{:?}", oracle.state));
        if i == 1 {
            assert_eq!(oracle.state, FreshnessState::RetractedEmpty);
        }
        if i == 4 {
            assert_eq!(oracle.state, FreshnessState::DisplacedByState("move".into()));
        }
        for x in [
            &active[i],
            &m.inspect_uri_indexed(u)?,
            &w.inspect_uri_indexed("team", u)?,
        ] {
            assert_eq!(
                (&x.state, x.high_water, ids(x), &x.body),
                (&oracle.state, oracle.high_water, ids(&oracle), &oracle.body),
                "i={i}"
            );
        }
    }
    assert!(states.len() >= 6);
    let mut fork = LiveStore::open(&dir.join("fork"))?;
    fork.put_auto("task", b"approval", Some(99), "doc")?;
    fork.put_auto("other", b"divergent", Some(1), "doc")?;
    let foreign = fork.logical_uri("team", 0)?;
    assert!(m.inspect_uri_indexed(&foreign).is_err());
    assert!(w.inspect_uri_indexed("team", &foreign).is_err());
    assert!(m.inspect_uri_indexed(&format!("{}0", refs[0])).is_err());
    drop((w, fork, m, snap));
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}

#[cfg(test)]
fn prepared(key: &str, i: u64, text: &str) -> Result<PreparedPut> {
    let hash = sha256::hex(&sha256::digest(text.as_bytes()));
    PreparedPut::from_bytes(&format!("default/kv/{key}/r/{hash}"), &hash, text.as_bytes(), i, "doc")
}
#[test]
fn ordered_empty_causes_survive_flush() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("ordered-deaths");
    let mut w = LiveStore::open(&dir)?;
    let mut inputs = vec![];
    for (key, text) in [
        ("x", "---\nstate_key: a\n---\nfirst"),
        ("x", "---\nstate_key: b\n---\nsecond"),
        ("y", "---\nsupersedes_offset: 1\nstate_key: a\n---\nthird"),
        ("z", "---\nstate_key: c\n---\nlast"),
        ("yy", "---\nsupersedes_offset: 3\nstate_key: c\n---\nend"),
    ] {
        inputs.push(prepared(key, 2, text)?);
    }
    w.writer.publish_batch(&Context::background(), inputs)?;
    w.put_auto("x", b"loser", Some(1), "doc")?;
    let uri = w.logical_uri("team", 0)?;
    w.flush()?;
    drop(w);
    let n = NativeView::open(&dir)?;
    assert_eq!(n.live.inspect_key("default/kv/x")?.2, Some(Some(0)));
    assert_eq!(n.live.inspect_key("default/kv/z")?.2, Some(None));
    assert_eq!(
        n.inspect("team", &uri)?.state,
        FreshnessState::DisplacedByState("a".into())
    );
    drop(n);
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}
#[test]
fn stride_and_tie_control() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("stride-ties");
    let mut w = LiveStore::open(&dir)?;
    let mut random = vec![];
    let mut worst = vec![];
    let mut seed = 243u64;
    for block in 0..128u64 {
        let mut batch = vec![];
        let n = if block == 0 { 63 } else { 64 };
        let start = w.writer.cut_for_bundle()?.count;
        for off in start..start + n {
            let group = off / 64;
            let mut key = format!("doc{off}");
            if off % 64 == 63 && (1..=6).contains(&group) {
                key = format!("case{group}");
            }
            if off % 64 == 63 {
                for (j, t) in [1, 8, 32].into_iter().enumerate() {
                    if (16 + j as u64 * 32..16 + j as u64 * 32 + t).contains(&group) {
                        key = format!("case{}", j + 4);
                    }
                }
            }
            if (8..=10).contains(&group) && off % 64 >= (64 - [1, 8, 32][(group - 8) as usize]) {
                key = format!("case{}", group - 7);
            }
            batch.push(prepared(
                &key,
                if group >= 8 { 2 } else { 1 },
                &format!("reference {off}"),
            )?);
        }
        w.writer.publish_batch(&Context::background(), batch)?;
        if block == 7 {
            for i in 1..=6 {
                worst.push(w.logical_uri("team", i * 64 + 63)?);
            }
        }
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let head = w.writer.cut_for_bundle()?.count;
        let count = 1 + seed % head;
        let off = (seed >> 20) % count;
        let u = w.indexed("team", |t| {
            let h = t.walk(count / 64 * 64, count, |_, _, _, _, _, _| Ok(()))?;
            Ok(t.mint(off)?.replace(&t.head.token(), &h.token()))
        })?;
        random.push(u);
    }
    let out = dir.join("v.dost");
    let pin = w.export(&out, "team", 1)?;
    drop(w);
    let m = SnapshotFile::open_readonly(&out, Some(&pin))?.mount()?;
    let w = LiveStore::open(&dir)?;
    for (case, u) in worst.iter().enumerate() {
        let expect = [1, 8, 32][case % 3];
        assert_eq!(w.inspect_uri_indexed("team", u)?.winners.len(), expect);
        let mut times = vec![];
        for _ in 0..100 {
            let now = std::time::Instant::now();
            let x = m.inspect_uri_indexed(u)?;
            times.push(now.elapsed().as_micros());
            assert_eq!(x.winners.len(), expect);
        }
        times.sort_unstable();
        println!(
            "stride63 layout={} ties={expect} median_us={} p95_us={}",
            if case < 3 { "packed" } else { "scattered" },
            times[49],
            times[94]
        );
    }
    let mut times = vec![];
    for u in random {
        let now = std::time::Instant::now();
        let x = m.inspect_uri_indexed(&u)?;
        times.push(now.elapsed().as_micros());
        assert_eq!(w.inspect_uri_indexed("team", &u)?.state, x.state);
    }
    times.sort_unstable();
    println!("random pairs=128 median_us={} p95_us={}", times[63], times[121]);
    drop(w);
    let p = dir.join(".dostoevsky-memory/anchors.bin");
    let f = fs::OpenOptions::new().write(true).open(&p).map_err(from_io)?;
    assert_eq!(f.metadata().map_err(from_io)?.len(), 8192);
    f.write_all_at(b"X", 0).map_err(from_io)?;
    assert!(NativeView::open(&dir)?.inspect("team", &worst[0]).is_err());
    f.set_len(8191).map_err(from_io)?;
    assert!(NativeView::open(&dir)?.inspect("team", &worst[0]).is_err());
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}

#[test]
fn large_reference_control() -> Result<()> {
    let Some(path) = std::env::var_os("DOST_SCALE_IMAGE") else {
        return Ok(());
    };
    let pin = std::env::var("DOST_SCALE_PIN").unwrap();
    let m = SnapshotFile::open_readonly(Path::new(&path), Some(&pin))?.mount()?;
    let head = m.a.head.count;
    require(head > 10000)?;
    let mut seed = 324859u64;
    for worst in [false, true] {
        let mut times = vec![];
        let mut ties = 0;
        let mut samples = Vec::new();
        for _ in 0..512 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mut count = 256 + seed % (head - 320);
            if worst {
                count = count / 64 * 64 + 63;
            }
            let mut off = (seed >> 19) % count;
            if worst {
                off = off.min(count - 64) / 64 * 64 + 63;
            }
            require(off < count)?;
            let u = m.indexed(|t| {
                let h = t.walk(count / 64 * 64, count, |_, _, _, _, _, _| Ok(()))?;
                Ok(t.mint(off)?.replace(&t.head.token(), &h.token()))
            })?;
            samples.push((off, u));
        }
        // Reopen to keep the issuer's verified bytes out of the receiving cache.
        let receiver = SnapshotFile::open_readonly(Path::new(&path), Some(&pin))?.mount()?;
        for (j, (off, u)) in samples.into_iter().enumerate() {
            let now = std::time::Instant::now();
            let x = receiver.inspect_uri_indexed(&u)?;
            let elapsed = now.elapsed().as_micros();
            if x.winners.len() > 1 {
                ties += 1;
            }
            require(x.offset == off)?;
            if j >= 12 {
                times.push(elapsed);
            }
        }
        times.sort_unstable();
        println!(
            "separate_receiver head={head} worst_residue={worst} ties={ties} n=500 median_us={} p95_us={} p99_us={}",
            times[249], times[474], times[494]
        );
    }
    Ok(())
}

// VISIBLE is a publication fence. A complete frame at EOF may still be unsynced.
fn marker(root: &Path) -> Result<Option<[u8; 64]>> {
    let path = root.join("VISIBLE");
    if !path.try_exists().map_err(from_io)? {
        require(!root.join("TAIL-ENABLED").try_exists().map_err(from_io)?)?;
        return Ok(None);
    }
    let fd = file(&path)?;
    if fd.metadata().map_err(from_io)?.len() == 8192 {
        let slot = read_ring(&fd)?;
        return Ok(Some(slot[..64].try_into().unwrap()));
    }
    let mut bytes = [0; 64];
    require(fd.metadata().map_err(from_io)?.len() == 64)?;
    fd.read_exact_at(&mut bytes, 0).map_err(from_io)?;
    disk::check(&bytes)?;
    require(&bytes[..8] == b"DVIS0001")?;
    Ok(Some(bytes))
}
fn replay_visible(dir: &Path, mut live: delta::LiveCut, visible: Option<[u8; 64]>) -> Result<delta::LiveCut> {
    let Some(bytes) = visible else { return Ok(live) };
    let goal = Snapshot {
        count: num(&bytes[8..16]),
        chain: bytes[16..48].try_into().unwrap(),
    };
    let l = live.bundle_head().count;
    if goal.count < l {
        return Ok(live);
    }
    if goal.count == l {
        require(live.bundle_head().chain == goal.chain)?;
        return Ok(live);
    }
    require(l > 0 && goal.count - l < 256)?;
    let pages = anchors::Pages::open(dir, false)?;
    let t = Target {
        name: "tail",
        head: &goal,
        live: Some(&live),
        open: &|i| file(&dir.join(&journal::log(i)[8..])).map(Input::Native),
        anchor: &|i| pages.get(i),
    };
    let mut records = Vec::new();
    let mut size = 0;
    let end = t.walk(l / 64 * 64, goal.count, |i, _, _, h, id, value| {
        if i < l {
            return Ok(());
        }
        if i == l {
            require(h.chain == live.bundle_head().chain)?;
        }
        let key = producer_parts(id).ok_or_else(bad)?.1;
        size += 128 + id.len() + value.len() + key.len();
        require(size < 524288)?;
        let mut r = Record {
            topic: TOPIC.into(),
            offset: i.try_into().map_err(|_| bad())?,
            id: id.into(),
            key: key.into(),
            ..Record::default()
        };
        r.value.set(value.to_vec());
        records.push(r);
        Ok(())
    })?;
    require(end.chain == goal.chain)?;
    live.overlay(&records, &goal)?;
    Ok(live)
}
impl LiveStore {
    pub fn idle_due(&self) -> bool {
        self.writer
            .cut_for_bundle()
            .is_ok_and(|h| h.count.saturating_sub(self.writer.budget().0) >= 16)
    }
    pub fn acknowledge(&mut self, ns: &str, offset: u64) -> Result<String> {
        let background = std::env::var_os("DOST_BACKGROUND").is_some()
            && enabled("DOST_RING")
            && enabled("DOST_TAIL")
            && std::env::var_os("DOST_OWNER").is_some()
            && AGENT.get() == Some(true);
        if background {
            self.writer.poll_owner()?;
        }
        if !enabled("DOST_TAIL") || !self.writer.can_defer() {
            self.flush()?;
            return self.logical_uri(ns, offset);
        }
        let uri = self.logical_uri(ns, offset)?;
        let head = self.writer.cut_for_bundle()?;
        if enabled("DOST_RING") {
            let (base, charge) = self.writer.budget();
            publish_ring(&self.dir.join(REL), &head, base, charge)?;
            if background && (head.count - base >= 128 || charge >= 262144) {
                self.writer.start_owner()?;
            }
            return Ok(uri);
        }
        let mut b = b"DVIS0001".to_vec();
        b.extend_from_slice(&head.count.to_le_bytes());
        b.extend_from_slice(&head.chain);
        b.resize(60, 0);
        disk::finish(&mut b);
        let root = self.dir.join(REL);
        disk::publish(&root, &root.join("VISIBLE"), |out| out.write_all(&b))?;
        if !root.join("TAIL-ENABLED").try_exists().map_err(from_io)? {
            disk::publish(&root, &root.join("TAIL-ENABLED"), |out| out.write_all(b"DVIS0001"))?;
        }
        Ok(uri)
    }
}

// Separate pages isolate the two writes. A reader cannot distinguish a torn
// write from damage to an acknowledged cut, so never return a stale fallback.
fn read_ring(fd: &File) -> Result<[u8; 104]> {
    require(fd.metadata().map_err(from_io)?.len() == 8192)?;
    for _ in 0..4 {
        let mut a = [0; 104];
        let mut b = [0; 104];
        fd.read_exact_at(&mut a, 0).map_err(from_io)?;
        fd.read_exact_at(&mut b, 4096).map_err(from_io)?;
        if [a, b].iter().any(|v| &v[..8] != b"DVIS0002" || disk::check(v).is_err()) {
            continue;
        }
        let x = num(&a[48..56]);
        let y = num(&b[48..56]);
        if x.is_multiple_of(2) && !y.is_multiple_of(2) && x.abs_diff(y) == 1 {
            let (old, new) = if x > y { (b, a) } else { (a, b) };
            require(num(&old[8..16]) <= num(&new[8..16]))?;
            return Ok(new);
        }
    }
    Err(bad())
}
fn root_digest(root: &Path) -> Result<[u8; 32]> {
    let f = file(&root.join("DELTA"))?;
    let mut delta = [0; 64];
    require(f.metadata().map_err(from_io)?.len() == 64)?;
    f.read_exact_at(&mut delta, 0).map_err(from_io)?;
    disk::check(&delta)?;
    require(&delta[..8] == b"DLIVE016")?;
    Ok(sha256::digest(&delta))
}
fn publish_ring(root: &Path, head: &Snapshot, base: u64, charge: usize) -> Result<()> {
    let started = Instant::now();
    let path = root.join("VISIBLE");
    require(base > 0 && head.count >= base && head.count - base < 256 && charge < 524288)?;
    let digest = root_digest(root)?;
    let frame = |seq| ring_frame(head, base, charge, digest, seq);
    if path.try_exists().map_err(from_io)? && file(&path)?.metadata().map_err(from_io)?.len() == 8192 {
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(from_io)?;
        let m = f.metadata().map_err(from_io)?;
        require(m.is_file() && m.nlink() == 1)?;
        let old = read_ring(&f)?;
        require(num(&old[8..16]) <= head.count)?;
        let seq = num(&old[48..56]).checked_add(1).ok_or_else(bad)?;
        f.write_all_at(&frame(seq), (seq % 2) * 4096).map_err(from_io)?;
        f.sync_data().map_err(from_io)?;
    } else {
        marker(root)?;
        disk::publish(root, &path, |w| {
            let mut pages = [0; 8192];
            pages[..104].copy_from_slice(&frame(0));
            pages[4096..4200].copy_from_slice(&frame(1));
            w.write_all(&pages)
        })?;
    }
    if !root.join("TAIL-ENABLED").try_exists().map_err(from_io)? {
        disk::publish(root, &root.join("TAIL-ENABLED"), |w| w.write_all(b"DVIS0002"))?;
    }
    if std::env::var_os("DOST_PROFILE").is_some() {
        eprintln!("ring_ms={:.3}", started.elapsed().as_secs_f64() * 1000.)
    }
    Ok(())
}
impl LiveStore {
    /// Explicit-order, small plain CLI writes only. None means no append was
    /// attempted. A post-append error must be retried with the same identity.
    pub fn try_direct_put(dir: &Path, ns: &str, key: &str, order: u64, body: &[u8]) -> Result<Option<String>> {
        if ["DOST_TAIL", "DOST_RING", "DOST_FAST_PUT"].iter().any(|k| !enabled(k))
            || body.len() > 4096
            || body.starts_with(b"---")
            || !dir.join(REL).join("VISIBLE").is_file()
        {
            return Ok(None);
        }
        require(
            !ns.is_empty() && ns.len() <= 128 && ns.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
        )?;
        let root = dir.join(REL);
        let key = if key.contains('/') {
            key.to_string()
        } else {
            format!("default/kv/{key}")
        };
        require(crate::valid_key(&key))?;
        let hash = sha256::hex(&sha256::digest(body));
        let doc = PreparedPut::from_bytes(&format!("{key}/r/{hash}"), &hash, body, order, "doc")?;
        let value = doc.0.value.as_deref().ok_or_else(bad)?;
        admission(value)?;
        let bytes = 128 + doc.0.key.len() + doc.0.id.len() + value.len();
        let started = Instant::now();
        let node = crate::open(dir)?;
        node.use_route_filters();
        let f = file(&root.join("VISIBLE"))?;
        if f.metadata().map_err(from_io)?.len() != 8192 {
            return Ok(None);
        }
        let slot = read_ring(&f)?;
        let mut head = Snapshot {
            count: num(&slot[8..16]),
            chain: slot[16..48].try_into().unwrap(),
        };
        let base = num(&slot[56..64]);
        let charge = u32::from_le_bytes(slot[64..68].try_into().unwrap()) as usize + bytes;
        let part = Partition::new(TOPIC, 0);
        let j = i64::try_from(head.count).map_err(|_| bad())?;
        if base == 0
            || head.count < base
            || head.count - base >= 255
            || charge >= 524288
            || root_digest(&root)? != slot[68..100]
            || !node.at_end(&part, j)?
            || node.at_end(&part, j - 1)?
        {
            return Ok(None);
        }
        let routes = Instant::now();
        disk::restore_only_routes(&node, &root, head.count)?;
        if std::env::var_os("DOST_PROFILE").is_some() {
            eprintln!("direct_routes_ms={:.3}", routes.elapsed().as_secs_f64() * 1000.)
        }
        if std::env::var_os("DOST_PROFILE").is_some() {
            eprintln!("direct_open_ms={:.3}", started.elapsed().as_secs_f64() * 1000.)
        }
        let now = Instant::now();
        let records = node.publish_batch(
            &Context::background(),
            &[Publication {
                topic: TOPIC.into(),
                message: doc.0,
            }],
        )?;
        if std::env::var_os("DOST_PROFILE").is_some() {
            eprintln!("direct_wal_ms={:.3}", now.elapsed().as_secs_f64() * 1000.)
        }
        let r = records.first().ok_or_else(bad)?;
        require(r.offset >= 0 && r.offset <= j)?;
        if r.offset == j {
            head.apply(head.count, &r.key, &r.id, r.value.get().ok_or_else(bad)?);
        }
        let uri = native_head(dir, ns, &head, None, true, |t| t.mint(r.offset as u64))?;
        if r.offset == j {
            publish_ring(&root, &head, base, charge)?
        }
        Ok(Some(uri))
    }
}

fn ring_frame(head: &Snapshot, base: u64, charge: usize, digest: [u8; 32], seq: u64) -> Vec<u8> {
    let mut b = b"DVIS0002".to_vec();
    for field in [
        &head.count.to_le_bytes()[..],
        &head.chain,
        &seq.to_le_bytes(),
        &base.to_le_bytes(),
        &(charge as u32).to_le_bytes(),
        &digest,
    ] {
        b.extend_from_slice(field)
    }
    disk::finish(&mut b);
    b
}

impl LiveStore {
    /// Offline recovery. The caller supplies the latest independent acknowledged
    /// receipt. No slot alone is evidence that the other cut was never acked.
    pub fn repair_visible(dir: &Path, ns: &str, receipt: &str) -> Result<String> {
        Self::repair_mode(dir, ns, receipt, false)
    }
    pub fn repair_mode(dir: &Path, ns: &str, receipt: &str, anchored: bool) -> Result<String> {
        let (cut, rest) = receipt
            .strip_prefix(&format!("dost://{ns}@"))
            .and_then(|s| s.split_once('/'))
            .ok_or_else(bad)?;
        let issued = SnapshotPin::parse(cut)?.count;
        let offset = rest
            .split_once('#')
            .ok_or_else(bad)?
            .0
            .parse::<u64>()
            .map_err(|_| bad())?;
        require(offset < issued)?;
        {
            let pages = anchors::Pages::open(dir, false)?;
            let goal = Snapshot {
                count: issued,
                chain: [0; 32],
            };
            let mut t = Target {
                name: ns,
                head: &goal,
                live: None,
                open: &|i| file(&dir.join(&journal::log(i)[8..])).map(Input::Native),
                anchor: &|i| pages.get(i),
            };
            let start = ((issued - 1) / 64).min(pages.count.saturating_sub(1)) * 64;
            let actual = t.walk(start, issued, |_, _, _, _, _, _| Ok(()))?;
            t.head = &actual;
            require(actual.token() == cut && t.mint(offset)? == receipt)?;
        }
        let mut w = Self::open(dir)?;
        let root = w.dir.join(REL);
        let path = root.join("VISIBLE");
        let f = file(&path)?;
        require(f.metadata().map_err(from_io)?.len() == 8192 && read_ring(&f).is_err())?;
        let head = w.writer.cut_for_bundle()?;
        let mut seq = 1;
        let mut cuts = Vec::new();
        for i in 0..2 {
            let mut slot = [0; 104];
            f.read_exact_at(&mut slot, i * 4096).map_err(from_io)?;
            if &slot[..8] == b"DVIS0002" && disk::check(&slot).is_ok() {
                let n = num(&slot[48..56]);
                require(n % 2 == i && num(&slot[8..16]) <= head.count)?;
                seq = seq.max(n);
                cuts.push((num(&slot[8..16]), <[u8; 32]>::try_from(&slot[16..48]).unwrap()));
            }
        }
        let next = (seq | 1).checked_add(1).ok_or_else(bad)?;
        let start = if anchored {
            cuts.iter()
                .map(|x| x.0)
                .fold(issued.min(w.writer.budget().0), u64::min)
                .saturating_sub(1)
                / 64
                * 64
        } else {
            0
        };
        let live = w.writer.snapshot()?;
        native_head(dir, ns, &head, Some(&live), true, |t| {
            let end = t.walk(start, head.count, |i, _, _, h, _, _| {
                for &(j, c) in &cuts {
                    if i == j {
                        require(h.chain == c)?
                    }
                }
                Ok(())
            })?;
            require(end.chain == head.chain)?;
            for &(j, c) in &cuts {
                if j == head.count {
                    require(head.chain == c)?
                }
            }
            t.inspect(receipt)?;
            Ok(())
        })?;
        drop(live);
        w.flush()?;
        let digest = root_digest(&root)?;
        let mut pages = [0; 8192];
        for i in 0..2 {
            let s = ring_frame(&head, head.count, 0, digest, next + i as u64);
            pages[i * 4096..i * 4096 + 104].copy_from_slice(&s);
        }
        disk::publish(&root, &path, |out| out.write_all(&pages))?;
        require(read_ring(&file(&path)?)?[16..48] == head.chain)?;
        Ok(head.token())
    }
}
