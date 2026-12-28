//! Experimental DOSTF001, exact-cut, raw segmented v3 profile.
use super::*;
use dostoevsky_core::extent::ExtentReader;
use std::{
    cell::RefCell,
    io::{self, BufReader, BufWriter},
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
};
mod anchors;
mod container;
pub(super) mod freeze;
mod inspect;
mod reference;
pub use freeze::{FrozenExport, PreCopy, PreparedExport};
pub use reference::NativeView;
mod journal;
use container::*;
pub use inspect::*;
use std::sync::OnceLock;
fn bad() -> Error {
    invalid("invalid DOSTF001 snapshot")
}
fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(bad())
    }
}
fn num(b: &[u8]) -> u64 {
    u64::from_le_bytes(b.try_into().unwrap())
}
fn file(p: &Path) -> Result<File> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)
        .map_err(from_io)?;
    let md = f.metadata().map_err(from_io)?;
    require(md.is_file() && md.nlink() == 1)?;
    Ok(f)
}
fn logical(root: &Path, path: &Path) -> Result<String> {
    let s = path.strip_prefix(root).ok().and_then(Path::to_str).ok_or_else(bad)?;
    let dir = if s == "MANIFEST" || s.ends_with(".run") {
        "history"
    } else if s == "DELTA" {
        "live"
    } else if s.starts_with("semantic-") {
        "live/manifests"
    } else if s.ends_with(".guide") {
        "live/guides"
    } else if s.ends_with(".kv") {
        "live/tables"
    } else if s == "live_flat.bits" || s.starts_with("forward-") || s.starts_with("bitmap-") || s == "FORWARD-NEXT" {
        "live/forward"
    } else {
        return Err(bad());
    };
    Ok(format!("{dir}/{s}"))
}
fn load(root: &Path, source: &Source<'_>) -> Result<(View, delta::LiveCut)> {
    let history = disk::load_source(root, source)?;
    require(history.runs.iter().all(|r| r.footer.starts_with(b"DMRUN006")))?;
    let live = delta::LiveCut::load_source(root, source)?;
    require(live.bundle_head().token() == history.head.token())?;
    Ok((history, live))
}
pub struct SnapshotFile {
    a: Arc<Archive>,
    segments: u64,
}
pub struct Mounted {
    defer: bool,
    a: Arc<Archive>,
    history: OnceLock<Result<View>>,
    live: OnceLock<Result<delta::LiveCut>>,
}
fn no_wal(path: &Path) -> Result<()> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    match fs::symlink_metadata(wal) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(bad()),
    }
}
impl SnapshotFile {
    /// A pin obtained separately from the writer authenticates the generation.
    pub fn open_readonly(path: &Path, pin: Option<&str>) -> Result<Self> {
        Self::open_configured(path, pin, 1)
    }
    #[doc(hidden)]
    pub fn open_configured(path: &Path, pin: Option<&str>, width: u64) -> Result<Self> {
        Self::open_probe(path, pin, width, false)
    }
    #[doc(hidden)]
    pub fn open_probe(path: &Path, pin: Option<&str>, width: u64, random: bool) -> Result<Self> {
        no_wal(path)?;
        let mut a = Archive::load(Arc::new(file(path)?), pin)?;
        Arc::get_mut(&mut a).ok_or_else(bad)?.configure(width)?;
        if random {
            #[cfg(target_os = "linux")]
            a.random()?;
            #[cfg(not(target_os = "linux"))]
            return Err(bad());
        }
        let segments = journal::roots(&a)?;
        for (name, magic) in [("history/MANIFEST", b"DMRUN001"), ("live/DELTA", b"DLIVE016")] {
            let mut h = [0; 8];
            a.input(name)?.read_exact_at(&mut h, 0).map_err(from_io)?;
            require(&h == magic)?;
        }
        Ok(Self { a, segments })
    }
    pub fn root(&self) -> &str {
        &self.a.root
    }
    pub fn cut(&self) -> String {
        self.a.head.token()
    }
    pub fn generation(&self) -> u64 {
        self.a.generation
    }
    pub fn store_id(&self) -> &str {
        &self.a.id
    }
    pub fn mount(&self) -> Result<Mounted> {
        self.mount_configured(true)
    }
    #[doc(hidden)]
    pub fn mount_configured(&self, defer: bool) -> Result<Mounted> {
        Ok(Mounted {
            defer,
            a: self.a.clone(),
            history: OnceLock::new(),
            live: OnceLock::new(),
        })
    }
    #[doc(hidden)]
    pub fn trace(&self) -> [u64; 14] {
        let mut out = [0; 14];
        for (i, n) in self.detailed_trace()[..16].iter().enumerate() {
            out[if i >= 14 { i - 10 } else { i }] += n;
        }
        out
    }
    #[doc(hidden)]
    pub fn enable_timers(&mut self) -> Result<()> {
        Arc::get_mut(&mut self.a).ok_or_else(bad)?.timing = true;
        Ok(())
    }
    #[doc(hidden)]
    pub fn detailed_trace(&self) -> [u64; 24] {
        let mut out = [0; 24];
        for (v, n) in out.iter_mut().zip(self.a.by_class.iter().chain(&self.a.ns)) {
            *v = n.load(std::sync::atomic::Ordering::Relaxed)
        }
        out
    }
    pub fn stats(&self) -> [u64; 5] {
        self.a.stats()
    }
    pub fn verify_all(&self) -> Result<()> {
        self.a.scrub()?;
        let m = self.mount_configured(false)?;
        let mut expected = journal::names(self.segments).collect::<BTreeSet<_>>();
        expected.extend(
            self.a
                .names()
                .into_iter()
                .filter(|p| p.starts_with("history/") || p.starts_with("live/")),
        );
        require(expected == self.a.names())?;
        disk::scrub_packed(m.history_view()?)?;
        m.live_view()?.verify_packed()?;
        journal::verify(&self.a)
    }
}
impl Mounted {
    fn resolve<T>(&self, prefix: &str, load: impl FnOnce(&Path, &Source<'_>) -> Result<T>) -> Result<T> {
        let root = Path::new("/@dostf001");
        let used = RefCell::new(BTreeSet::new());
        let open = |p: &Path| {
            let name = logical(root, p)?;
            require(name.starts_with(prefix))?;
            used.borrow_mut().insert(name.clone());
            self.a.input(&name)
        };
        let result = load(
            root,
            &Source {
                resolve: Some(&open),
                collect: None,
                flat_count: self
                    .a
                    .names()
                    .contains("live/forward/live_flat.bits")
                    .then_some(self.a.head.count),
                guided: prefix == "live/" && self.a.names().iter().any(|n| n.starts_with("live/guides/")),
                defer: self.defer,
            },
        )?;
        require(used.into_inner() == self.a.names().into_iter().filter(|n| n.starts_with(prefix)).collect())?;
        Ok(result)
    }
    fn history_view(&self) -> Result<&View> {
        self.history
            .get_or_init(|| {
                self.resolve("history/", |p, src| {
                    io_class!(1);
                    if self.a.head.count == 0 {
                        require(
                            self.a.head.chain == [0; 32]
                                && src.bytes(p.join("MANIFEST"), 28)? == empty_root(b"DMRUN001", 28),
                        )?;
                        return Ok(View::default());
                    }
                    let mut h = disk::load_source(p, src)?;
                    if let Some(n) = src.flat_count.filter(|_| src.defer) {
                        let bits = self.a.input("live/forward/live_flat.bits")?;
                        require(bits.byte_len().map_err(from_io)? == n.div_ceil(8))?;
                        h.settled = Some(bits);
                    }
                    require(
                        h.head.token() == self.a.head.token()
                            && h.runs.iter().all(|r| r.footer.starts_with(b"DMRUN006")),
                    )?;
                    Ok(h)
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }
    fn live_view(&self) -> Result<&delta::LiveCut> {
        self.live
            .get_or_init(|| {
                self.resolve("live/", |p, src| {
                    if self.a.head.count == 0 {
                        require(
                            self.a.head.chain == [0; 32]
                                && src.bytes(p.join("DELTA"), 64)? == empty_root(b"DLIVE016", 64),
                        )?;
                        return Ok(delta::LiveCut::default());
                    }
                    let l = delta::LiveCut::load_source(p, src)?;
                    require(l.bundle_head().token() == self.a.head.token())?;
                    let next = src.bytes(p.join("FORWARD-NEXT"), 12)?;
                    require(next.len() == 12)?;
                    disk::check(&next)?;
                    Ok(l)
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }
    pub fn warm_indexes(&self) -> Result<()> {
        self.history_view()?;
        self.live_view()?;
        Ok(())
    }
    pub fn initialized(&self) -> (bool, bool) {
        (self.history.get().is_some(), self.live.get().is_some())
    }

    pub fn history(&self, q: &[&str], k: usize) -> Result<LivePage> {
        let view = self.history_view()?;
        io_class!(3);
        view.search(&Context::background(), q, "", k)
    }
    /// Exclusive journal cut. A full-run boundary can reuse packed masks.
    pub fn history_before(&self, q: &[&str], k: usize, cut: u64) -> Result<LivePage> {
        require(cut <= self.a.head.count)?;
        if cut == self.a.head.count {
            return self.history(q, k);
        }
        let runs = &self.history_view()?.runs;
        let end = runs.partition_point(|r| r.end <= cut);
        if cut == 0 || runs[..end].last().is_some_and(|r| r.end == cut) {
            let mut view = View {
                runs: runs[..end].to_vec(),
                ..View::default()
            };
            if let Some(r) = view.runs.last() {
                view.head = Snapshot {
                    count: r.end,
                    chain: r.chain,
                }
            }
            return view.search(&Context::background(), q, "", k);
        }
        journal::history_before(&self.a, q, k, cut)
    }
    pub fn live(&self, q: &[&str], k: usize) -> Result<LivePage> {
        let view = self.live_view()?;
        io_class!(3);
        view.search(&Context::background(), q, "", k)
    }
    pub fn read_checked(&self, offset: u64, producer: &str) -> Result<Vec<u8>> {
        journal::read(&self.a, offset, producer)
    }
    /// Immutable evidence reference. It identifies a record, never a live-state assertion.
    pub fn uri(&self, hit: &SearchHit) -> String {
        format!("dost://{}@{}/{}#{}", self.a.id, self.a.root, hit.offset, hit.sha256)
    }
    pub fn deref_uri(&self, uri: &str) -> Result<Vec<u8>> {
        let prefix = format!("dost://{}@{}/", self.a.id, self.a.root);
        let (s, hash) = uri
            .strip_prefix(&prefix)
            .and_then(|p| p.split_once('#'))
            .ok_or_else(bad)?;
        let offset = s.parse::<u64>().map_err(|_| bad())?;
        require(offset.to_string() == s && hash.len() == 64)?;
        let value = journal::read_hash(&self.a, offset, hash)?;
        Ok(stored_content(&value).ok_or_else(bad)?.1.to_vec())
    }
    pub fn body(&self, h: &SearchHit) -> Result<Vec<u8>> {
        let id = format!("{}/{}", h.revision_id, h.order);
        let (_, key, hash, _) = producer_parts(&id).ok_or_else(bad)?;
        require(key == h.key && hash == h.sha256 && h.offset >= 0)?;
        let v = self.read_checked(h.offset as u64, &id)?;
        let (p, b) = stored_content(&v).ok_or_else(bad)?;
        require(p == h.path)?;
        Ok(b.to_vec())
    }
}
/// Caller supplies the stable store name and a new, nonzero generation.
pub fn export(dir: &Path, out: &Path, id: &str, g: u64) -> Result<String> {
    require(
        g != 0
            && id.len() <= 128
            && !id.is_empty()
            && id.bytes().all(|x| x.is_ascii_alphanumeric() || b"_-".contains(&x)),
    )?;
    no_wal(out)?;
    let lock = file(&dir.join("journal.lock"))?;
    lock.try_lock().map_err(|_| invalid("source busy"))?;
    pack_locked(dir, out, id, g)
}
fn empty_root(magic: &[u8], n: usize) -> Vec<u8> {
    let mut b = magic.to_vec();
    b.resize(n - 4, 0);
    disk::finish(&mut b);
    b
}
fn pack_locked(dir: &Path, out: &Path, id: &str, g: u64) -> Result<String> {
    no_wal(out)?;
    let (head, mut parts) = projection_parts(dir)?;
    journal::collect(dir, &head, &mut parts)?;
    finish_export(out, id, g, &head, parts)
}
// Metadata collection retains virtual extents, never a descriptor per run.
struct Probe(PathBuf, u64, u64, u64);
impl ExtentReader for Probe {
    fn byte_len(&self) -> io::Result<u64> {
        Ok(self.3)
    }
    fn read_exact_at(&self, b: &mut [u8], at: u64) -> io::Result<()> {
        let f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.0)?;
        let m = f.metadata()?;
        if (m.dev(), m.ino(), m.len()) != (self.1, self.2, self.3)
            || m.nlink() != 1
            || at > self.3
            || b.len() as u64 > self.3 - at
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        FileExt::read_exact_at(&f, b, at)
    }
}
fn projection_parts(dir: &Path) -> Result<(Snapshot, BTreeMap<String, Part>)> {
    projected(dir, None)
}
struct RootBytes(Vec<u8>);
impl ExtentReader for RootBytes {
    fn byte_len(&self) -> io::Result<u64> {
        Ok(self.0.len() as u64)
    }
    fn read_exact_at(&self, b: &mut [u8], at: u64) -> io::Result<()> {
        let start = usize::try_from(at).map_err(|_| io::ErrorKind::InvalidData)?;
        let end = start.checked_add(b.len()).ok_or(io::ErrorKind::InvalidData)?;
        b.copy_from_slice(self.0.get(start..end).ok_or(io::ErrorKind::UnexpectedEof)?);
        Ok(())
    }
}
fn projected(
    dir: &Path,
    roots: Option<&BTreeMap<String, Arc<RootBytes>>>,
) -> Result<(Snapshot, BTreeMap<String, Part>)> {
    let root = dir.join(".dostoevsky-memory/segments-v1");
    for p in [
        dir.to_owned(),
        dir.join("segments"),
        dir.join(".dostoevsky-memory"),
        root.clone(),
        root.join("key-levels"),
    ] {
        match fs::symlink_metadata(&p) {
            Ok(m) => require(m.is_dir())?,
            Err(e) if p == root.join("key-levels") && e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(from_io(e)),
        }
    }
    let seen = RefCell::new(BTreeMap::new());
    let open = |p: &Path| {
        let name = logical(&root, p)?;
        if let Some(bytes) = roots.and_then(|r| r.get(&name)) {
            return Ok(Input::Virtual(bytes.clone()));
        }
        seen.borrow_mut().insert(name, Part::Disk(p.into()));
        let m = file(p)?.metadata().map_err(from_io)?;
        Ok(Input::Virtual(Arc::new(Probe(p.into(), m.dev(), m.ino(), m.len()))))
    };
    let guides = RefCell::new(BTreeMap::new());
    let (v, _l) = load(
        &root,
        &Source {
            resolve: Some(&open),
            collect: Some(&guides),
            guided: false,
            flat_count: None,
            defer: false,
        },
    )?;
    open(&root.join("FORWARD-NEXT"))?;
    let mut parts = seen.into_inner();
    if let Some(r) = roots {
        parts.insert(
            "live/forward/FORWARD-NEXT".into(),
            Part::Bytes(r["live/forward/FORWARD-NEXT"].0.clone()),
        );
    }
    parts.insert(
        "live/forward/live_flat.bits".into(),
        Part::Stream(_l.membership_reader()?),
    );
    for (path, bytes) in guides.into_inner() {
        parts.insert(logical(&root, &path)?, Part::Bytes(bytes));
    }
    parts.retain(|k, _| !k.starts_with("live/manifests/"));
    let mut m = b"DMRUN001".to_vec();
    m.resize(24, 0);
    for r in &v.runs {
        write_u32(&mut m, r.footer.len() as u32);
        m.extend(&r.footer);
    }
    disk::finish(&mut m);
    parts.insert("history/MANIFEST".into(), Part::Bytes(m));
    let header = match roots {
        Some(r) => r["live/DELTA"].0.clone(),
        None => fs::read(root.join("DELTA")).map_err(from_io)?,
    };
    let (h, b, tip) = delta::semantic::portable(&root, &header)?;
    parts.insert("live/DELTA".into(), Part::Bytes(h));
    parts.insert(format!("live/manifests/semantic-base-{tip:016x}.bin"), Part::Bytes(b));
    Ok((v.head, parts))
}
fn finish_export(out: &Path, id: &str, g: u64, head: &Snapshot, parts: BTreeMap<String, Part>) -> Result<String> {
    no_wal(out)?;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = parent.join(format!(".dost-{}-{g}.partial", std::process::id()));
    let f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&stage)
        .map_err(from_io)?;
    let result = (|| {
        let hash = pack(f, g, id, head, parts)?;
        SnapshotFile::open_readonly(&stage, Some(&hash))?.verify_all()?;
        let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).map_err(|_| bad());
        let (a, b) = (c(&stage)?, c(out)?);
        // SAFETY: both strings remain valid until renameat2 returns.
        if unsafe {
            #[cfg(target_os = "macos")]
            {
                libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL)
            }
            #[cfg(target_os = "linux")]
            libc::renameat2(
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } != 0
        {
            return Err(from_io(io::Error::last_os_error()));
        }
        File::open(parent).and_then(|d| d.sync_all()).map_err(from_io)?;
        Ok(hash)
    })();
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result
}

/// Select agent defaults or eager checkpoints on this thread and restore on unwind.
pub fn with_agent_mode<T>(active: bool, run: impl FnOnce() -> T) -> T {
    struct Reset(Option<bool>);
    impl Drop for Reset {
        fn drop(&mut self) {
            AGENT.set(self.0)
        }
    }
    let _reset = Reset(AGENT.replace(Some(active)));
    run()
}
/// A single writer. Export drains both projections while retaining the journal lock.
pub struct LiveStore {
    settled: bool,
    owner: Arc<()>,
    anchors: std::sync::Mutex<()>,
    dir: PathBuf,
    writer: delta::BufferedLive,
}
impl LiveStore {
    pub fn open(dir: &Path) -> Result<Self> {
        dostoevsky_core::goos::mkdir_all(dir).map_err(from_io)?;
        let dir = dir.canonicalize().map_err(from_io)?;
        let ctx = Context::background();
        let root = dir.join(".dostoevsky-memory/segments-v1/DELTA");
        let existing = root.try_exists().map_err(from_io)?;
        if existing {
            let mut h = [0; 8];
            file(&root)?.read_exact_at(&mut h, 0).map_err(from_io)?;
            require(&h == b"DLIVE016")?
        }
        let raw = SegmentWriter::open(&dir, &ctx)?;
        let t = Instant::now();
        let writer = if existing && enabled("DOST_TAIL") {
            raw.interactive(&ctx)?
        } else {
            raw.into_managed_live(&ctx)?
        };
        if std::env::var_os("DOST_PROFILE").is_some() {
            eprintln!("live_open_ms={:.3}", t.elapsed().as_secs_f64() * 1000.);
        }
        let mut writer = if existing {
            writer
        } else {
            writer.with_semantic_edits()?
        };
        if enabled("DOST_TAIL") && enabled("DOST_COALESCE") {
            writer.enable_coalescing();
        }
        Ok(Self {
            settled: false,
            owner: Arc::new(()),
            dir,
            writer,
            anchors: Default::default(),
        })
    }
    /// Captures identity only. Later reads must reproduce the exact chain.
    pub fn capture(&self) -> Result<ExportCut> {
        Ok(ExportCut {
            dir: self.dir.clone(),
            head: self.writer.cut_for_bundle()?,
        })
    }
    #[doc(hidden)]
    pub fn seed_fixture(&mut self, n: usize) -> Result<()> {
        require(self.writer.snapshot()?.bundle_head().count == 0)?;
        for start in (0..n).step_by(512) {
            let mut batch = Vec::with_capacity(512);
            for i in start..n.min(start + 512) {
                let body = format!("replacement item{i} team group{}", i % 997);
                let hash = sha256::hex(&sha256::digest(body.as_bytes()));
                batch.push(PreparedPut::from_bytes(
                    &format!("default/kv/item{i}/r/{hash}"),
                    &hash,
                    body.as_bytes(),
                    1,
                    "doc",
                )?);
            }
            self.writer.publish_batch(&Context::background(), batch)?;
        }
        self.flush()
    }
    /// A missing winner at a nonzero watermark is still a used operation ID.
    pub fn witness(&self, ns: &str, id: &str) -> Result<Option<UriInspection>> {
        require(crate::valid_component(id))?;
        let (h, ids, _) = self.writer.snapshot()?.inspect_key(&format!("guard/edit/{id}"))?;
        if h == 0 && ids.is_empty() {
            return Ok(None);
        }
        require(ids.len() == 1)?;
        let uri = self.logical_uri(ns, ids[0])?;
        let v = self.inspect_uri_indexed(ns, &uri)?;
        require(v.state == FreshnessState::Current)?;
        Ok(Some(v))
    }
    pub fn put_auto(&mut self, key: &str, content: &[u8], order: Option<u64>, path: &str) -> Result<i64> {
        let expanded;
        let key = if key.contains('/') {
            key
        } else {
            expanded = format!("default/kv/{key}");
            &expanded
        };
        require(crate::valid_key(key))?;
        let order = match order {
            Some(n) => n,
            None => self.writer.snapshot()?.next_order(key)?,
        };
        self.put(key, content, order, path)
    }
    pub fn put(&mut self, key: &str, content: &[u8], order: u64, path: &str) -> Result<i64> {
        let hash = sha256::hex(&sha256::digest(content));
        let doc = PreparedPut::from_bytes(&format!("{key}/r/{hash}"), &hash, content, order, path)?;
        self.settled = false;
        self.writer
            .publish_batch(&Context::background(), vec![doc])?
            .first()
            .copied()
            .ok_or_else(bad)
    }
    pub fn flush(&mut self) -> Result<()> {
        self.writer.flush()?;
        self.settled = true;
        Ok(())
    }
    pub fn export(&mut self, out: &Path, id: &str, g: u64) -> Result<String> {
        require(
            g != 0
                && !id.is_empty()
                && id.len() <= 128
                && id.bytes().all(|x| x.is_ascii_alphanumeric() || b"_-".contains(&x)),
        )?;
        self.flush()?;
        if self.writer.snapshot()?.bundle_head().count == 0 {
            let mut parts = BTreeMap::from([
                ("history/MANIFEST".to_owned(), Part::Bytes(empty_root(b"DMRUN001", 28))),
                ("live/DELTA".to_owned(), Part::Bytes(empty_root(b"DLIVE016", 64))),
            ]);
            let head = Snapshot::default();
            journal::collect(&self.dir, &head, &mut parts)?;
            return finish_export(out, id, g, &head, parts);
        }
        pack_locked(&self.dir, out, id, g)
    }
}
#[test]
fn native_roundtrip_without_source() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("bundle-roundtrip");
    let src = dir.join("store");
    let out = dir.join("roundtrip.dost");
    let ctx = Context::background();
    fs::create_dir(&src).map_err(from_io)?;
    let mut w = SegmentWriter::open(&src, &ctx)?
        .into_managed_live(&ctx)?
        .with_semantic_edits()?;
    w.publish_batch(
        &ctx,
        vec![
            super::tests::put("a", "first rust rust", 1),
            super::tests::put("b", "second rust", 1),
        ],
    )?;
    w.flush()?;
    assert!(export(&src, &out, "tiny", 1).is_err());
    drop(w);
    let pin = export(&src, &out, "tiny", 1)?;
    assert!(export(&src, &out, "tiny", 2).is_err());
    dostoevsky_core::goos::remove_all(&src).map_err(from_io)?;
    let wal = dir.join("roundtrip.dost-wal");
    fs::write(&wal, b"pending").map_err(from_io)?;
    assert!(SnapshotFile::open_readonly(&out, Some(&pin)).is_err());
    fs::remove_file(wal).map_err(from_io)?;
    let s = SnapshotFile::open_readonly(&out, Some(&pin))?;
    s.verify_all()?;
    let m = s.mount()?;
    assert_eq!(m.initialized(), (false, false));
    m.history(&["first"], 3)?;
    assert_eq!(m.initialized(), (true, false));
    let other = s.mount()?;
    other.live(&["first"], 3)?;
    assert_eq!(other.initialized(), (false, true));
    drop(other);
    drop(s);
    fs::remove_file(out).map_err(from_io)?;
    for page in [m.history(&["first"], 3)?, m.live(&["first"], 3)?] {
        assert_eq!(page.results.len(), 1);
        assert_eq!(m.body(&page.results[0])?, b"first rust rust");
    }
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}

#[test]
fn empty_auto_and_exclusive_history() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("bundle-history-before");
    let src = dir.join("native");
    let mut w = LiveStore::open(&src)?;
    let empty = dir.join("zero.dost");
    let pin = w.export(&empty, "demo", 1)?;
    let z = SnapshotFile::open_readonly(&empty, Some(&pin))?;
    z.verify_all()?;
    assert!(z.mount()?.live(&["x"], 1)?.results.is_empty());
    assert!(z.mount()?.history(&["x"], 1)?.results.is_empty());
    assert_eq!(w.put_auto("theme", b"red paper", Some(8), "doc")?, 0);
    assert_eq!(w.put_auto("theme", b"blue paper", None, "doc")?, 1);
    w.put_auto("other", b"---\nsupersedes_offset: 1\n---\nnew", None, "doc")?;
    w.flush()?;
    drop(w);
    let mut w = LiveStore::open(&src)?;
    w.put_auto("theme", b"green paper", None, "doc")?;
    let out = dir.join("four.dost");
    let pin = w.export(&out, "demo", 2)?;
    let f = SnapshotFile::open_readonly(&out, Some(&pin))?;
    f.verify_all()?;
    let m = f.mount()?;
    for (cut, order) in [(0, None), (1, Some(8)), (2, Some(9)), (3, None), (4, Some(10))] {
        let page = m.history_before(&["paper"], 10, cut)?;
        assert_eq!(page.results.first().map(|h| h.order), order, "cut {cut}");
    }
    assert!(m.history_before(&["paper"], 10, 5).is_err());
    for q in [["paper", "green"], ["green", "paper"]] {
        let h = m.history(&q, 1)?;
        assert_eq!(h.results[0].key, "default/kv/theme");
        assert_eq!(m.live(&q, 1)?.results[0].order, 10);
    }
    drop(w);
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}

/// Independent export for a raw append-only store. Reconstruct both indexes
/// privately. Losing the source mid-copy is an error, never a shorter export.
pub struct ExportCut {
    dir: PathBuf,
    head: Snapshot,
}
impl ExportCut {
    pub fn export(self, out: &Path, id: &str, g: u64) -> Result<String> {
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        no_wal(out)?;
        require(!out.try_exists().map_err(from_io)?)?;
        let parent = out
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        struct Stage(PathBuf);
        impl Drop for Stage {
            fn drop(&mut self) {
                let _ = dostoevsky_core::goos::remove_all(&self.0);
            }
        }
        let path = parent.join(format!(
            ".dost-private-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).map_err(from_io)?;
        let stage = Stage(path);
        let mut w = LiveStore::open(&stage.0)?;
        journal::copy_prefix(&self.dir, &self.head, &mut w)?;
        w.export(out, id, g)
    }
}
#[test]
fn captured_export_excludes_later_writes() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("bundle-capture");
    let mut w = LiveStore::open(&dir.join("native"))?;
    w.put_auto("theme", b"first", None, "doc")?;
    let cut = w.capture()?;
    w.put_auto("theme", b"later", None, "doc")?;
    let out = dir.join("first.dost");
    let pin = cut.export(&out, "source", 1)?;
    let f = SnapshotFile::open_readonly(&out, Some(&pin))?;
    assert_eq!(f.a.head.count, 1);
    assert_eq!(f.mount()?.live(&["first"], 1)?.results.len(), 1);
    assert!(!dir.join("native/.dostoevsky-memory/segments-v1/DELTA").exists());
    w.flush()?;
    drop(w);
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}

#[test]
fn evidence_uri_and_settled_mask_are_cut_bound() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("evidence-uri");
    let mut w = LiveStore::open(&dir.join("native"))?;
    let old = dir.join("first.dost");
    let new = dir.join("second.dost");
    w.put_auto("theme", b"first", Some(4), "doc")?;
    let p = w.export(&old, "prefs", 1)?;
    w.put_auto("theme", b"retry", Some(2), "doc")?;
    w.put_auto("theme", b"second", Some(5), "doc")?;
    w.put_auto("test", b"---\nsupersedes_offset: 2\n---\nthird", None, "doc")?;
    let p2 = w.export(&new, "prefs", 2)?;
    let first = SnapshotFile::open_readonly(&old, Some(&p))?.mount()?;
    let s = SnapshotFile::open_readonly(&new, Some(&p2))?;
    let m = s.mount()?;
    let oracle = s.mount_configured(false)?;
    for term in ["first", "retry", "second", "third"] {
        let offsets = |page: LivePage| page.results.into_iter().map(|h| h.offset).collect::<Vec<_>>();
        let expected = offsets(oracle.history(&[term], 10)?);
        assert_eq!(offsets(m.history(&[term], 10)?), expected);
        assert_eq!(offsets(m.live(&[term], 10)?), expected);
    }
    let hit = &m.history_before(&["first"], 1, 2)?.results[0];
    let uri = m.uri(hit);
    assert_eq!(m.deref_uri(&uri)?, b"first");
    assert!(first.deref_uri(&uri).is_err());
    assert!(m.deref_uri(&uri.replace("/0#", "/00#")).is_err());
    assert!(m.deref_uri(&uri.replace("/0#", "/1#")).is_err());
    assert!(m.deref_uri(&uri[..uri.len() - 1]).is_err());
    drop(w);
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}
