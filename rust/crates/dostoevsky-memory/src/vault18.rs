//! Experimental single-writer API. Encrypted WAL and session-private projection.
#![allow(dead_code, unused_imports)]
include!("crypto18.inc");
include!("wal18.inc");
use crate::{
    index::segments::delta::{LiveCut, WaveLab},
    PreparedPut,
};
use dostoevsky_core::node::Context;
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
fn err(e: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{e:?}"))
}
pub struct Vault(PathBuf);

/// What a vault can say about where it keeps its files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaultInfo {
    /// `guest_os_only_virtiofs` on a Linux VirtioFS or FUSE mount, where a sync reaches the guest's view only and
    /// says nothing about the host's disk; `local_filesystem` everywhere else.
    pub durability_scope: &'static str,
}

#[cfg(target_os = "linux")]
fn durability_scope(path: &Path) -> io::Result<&'static str> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `name` ends with a zero and `stat` is room for one `statfs`, read only after the call succeeded.
    let kind = unsafe {
        if libc::statfs(name.as_ptr(), stat.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        stat.assume_init().f_type
    };
    Ok(scope_of(kind as u64))
}
#[cfg(not(target_os = "linux"))]
fn durability_scope(_: &Path) -> io::Result<&'static str> {
    Ok("local_filesystem")
}
/// The scope of a Linux filesystem by its `statfs` type: FUSE's magic, which VirtioFS mounts report too.
#[cfg(any(target_os = "linux", test))]
fn scope_of(kind: u64) -> &'static str {
    if kind == 0x6573_5546 {
        "guest_os_only_virtiofs"
    } else {
        "local_filesystem"
    }
}
#[test]
fn a_fuse_mount_is_reported_as_the_guests_scope_only() {
    assert_eq!(scope_of(0x6573_5546), "guest_os_only_virtiofs");
    assert_eq!(scope_of(0xEF53), "local_filesystem");
}
mod durable30;
mod lifecycle;
pub use durable30::{GroupWriter, TailPolicy, TailReport, WalFault};
mod persistent;
mod ranked;
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = dostoevsky_core::goos::remove_all(&self.0);
    }
}
pub struct Compartment {
    ranked: Option<ranked::View>,
    rank_status: &'static str,
    rank_path: PathBuf,
    /// Opt-in prototype: keep the saved ranked view in the paged format.
    rank_paged: bool,
    root26: Option<persistent::Root>,
    /// `None` for a ranked-only handle, which keeps no plain index.
    live: Option<Projection>,
    _mount: Option<crate::index::segments::pages::Mount>,
    /// Made when first needed; a ranked-only handle may never need it.
    scratch: std::sync::OnceLock<Temp>,
    /// The vault directory, where the scratch directory goes.
    base: PathBuf,
    file: lifecycle::WalGuard,
    anchor: durable30::Anchor,
    key: Key,
    state: State,
    failed: bool,
    degraded_slots: u8,
}
fn compartment_key(id: &str, master: &[u8]) -> R<Key> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(bad());
    }
    derive(&master.try_into().map_err(err)?, b"dost-v42.18-test", id.as_bytes())
}
impl Vault {
    pub fn open(path: &Path) -> R<Self> {
        dostoevsky_core::goos::mkdir_all(path)?;
        Ok(Self(path.canonicalize()?))
    }
    pub fn info(&self) -> R<VaultInfo> {
        Ok(VaultInfo {
            durability_scope: durability_scope(&self.0)?,
        })
    }
    pub fn compartment(&self, id: &str, master: &[u8]) -> R<Compartment> {
        self.compartment_with_persistence(id, master, None)
    }
    pub fn compartment_with_persistence(&self, id: &str, master: &[u8], persistent: Option<bool>) -> R<Compartment> {
        self.access(id, master, persistent, None)
    }
    pub fn create_new(&self, id: &str, master: &[u8]) -> R<Compartment> {
        self.access(id, master, None, Some(true))
    }
    pub fn open_existing(&self, id: &str, master: &[u8]) -> R<Compartment> {
        self.access(id, master, None, Some(false))
    }
    /// A handle for `d0`, `flush_ranked` and writes only: it builds no plain index, so it opens without one, and
    /// `search` refuses. With a view saved by `flush_ranked`, the first ranked query needs no rebuild.
    pub fn ranked_only(&self, id: &str, master: &[u8], create: bool) -> R<Compartment> {
        self.access_mode(id, master, Some(false), Some(create), true)
    }
    fn access(&self, id: &str, master: &[u8], persistent: Option<bool>, create: Option<bool>) -> R<Compartment> {
        self.access_mode(id, master, persistent, create, false)
    }
    fn access_mode(
        &self,
        id: &str,
        master: &[u8],
        persistent: Option<bool>,
        create: Option<bool>,
        ranked_only: bool,
    ) -> R<Compartment> {
        let clock = Instant::now();
        let key = compartment_key(id, master)?;
        let derived = clock.elapsed();
        let (anchor, file, key, state, fresh, degraded_slots) = durable30::acquire(&self.0, id, key, create)?;
        let recovered = clock.elapsed();
        lifecycle::sweep(&self.0, &key, !fresh)?;
        let enabled = persistent.unwrap_or(true);
        let mut root26 = if enabled {
            Some(persistent::Root::new(&self.0, &key)?)
        } else {
            None
        };
        if let Some(root) = root26.as_mut() {
            if !fresh {
                let dir = lifecycle::name(&self.0, &key)?;
                fs::DirBuilder::new().mode(0o700).create(&dir)?;
                let scratch = Temp(dir.clone());
                let _mount = crate::index::segments::pages::mount(&dir, &key)?;
                if enabled {
                    crate::index::segments::pages::align27(&dir)?;
                }
                let mount_start = clock.elapsed();
                match root.restore(&file, &key, &state, &dir) {
                    Ok(live) => {
                        if std::env::var_os("DOST_PROFILE").is_some() {
                            eprintln!(
                                "prepare_us={} checkpoint_us={}",
                                (mount_start - recovered).as_micros(),
                                (clock.elapsed() - mount_start).as_micros()
                            );
                            eprintln!(
                                "derive_us={} wal_us={} mount_us={} writer={}",
                                derived.as_micros(),
                                (recovered - derived).as_micros(),
                                (clock.elapsed() - recovered).as_micros(),
                                live.tx.is_some()
                            );
                        }
                        if std::env::var_os("DOST_TRACE26").is_some() {
                            eprintln!("restore26 {} {}", root.through, state.seq - root.through);
                        }
                        return Ok(Compartment {
                            ranked: None,
                            rank_status: "cold",
                            rank_path: self.0.join(format!("{id}.d0.rank")),
                            rank_paged: false,
                            anchor,
                            root26,
                            live: Some(live),
                            _mount: Some(_mount),
                            scratch: scratch.into(),
                            base: self.0.clone(),
                            file,
                            key,
                            state,
                            failed: false,
                            degraded_slots,
                        });
                    }
                    Err(e) => {
                        if std::env::var_os("DOST_TRACE26").is_some() {
                            eprintln!("fallback26 {e:?}");
                        }
                    }
                }
            }
        }

        if ranked_only {
            // `acquire` has authenticated the whole WAL; the ranked view is built or loaded when first asked.
            return Ok(Compartment {
                ranked: None,
                rank_status: "cold",
                rank_path: self.0.join(format!("{id}.d0.rank")),
                rank_paged: false,
                anchor,
                root26,
                live: None,
                _mount: None,
                scratch: Default::default(),
                base: self.0.clone(),
                file,
                key,
                state,
                failed: false,
                degraded_slots,
            });
        }
        let dir = lifecycle::name(&self.0, &key)?;
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let scratch = Temp(dir.clone());
        let _mount = crate::index::segments::pages::mount(&dir, &key)?;
        if enabled {
            crate::index::segments::pages::align27(&dir)?;
        }
        let live = Projection::new(dir, false)?;
        if !fresh {
            let check = replay_scan(
                false,
                |scope, body| {
                    if scope != 0 {
                        return Err(bad());
                    }
                    live.push(decode(body)?)?;
                    Ok(())
                },
                &file,
                &key,
                State::empty(),
                false,
            )?;
            if check.incomplete != 0 || check.state != state {
                return Err(bad());
            }
            live.cut()?;
        }
        Ok(Compartment {
            ranked: None,
            rank_status: "cold",
            rank_path: self.0.join(format!("{id}.d0.rank")),
            rank_paged: false,
            anchor,
            root26,
            live: Some(live),
            _mount: Some(_mount),
            scratch: scratch.into(),
            base: self.0.clone(),
            file,
            key,
            state,
            failed: false,
            degraded_slots,
        })
    }
}
// UTF-8 key TAB positive order TAB text LF, up to 1,024 rows.
fn decode(batch: &[u8]) -> R<Vec<PreparedPut>> {
    if batch.starts_with(ranked::MAGIC) {
        return ranked::legacy(batch);
    }
    if batch.len() > MAX || !batch.ends_with(b"\n") {
        return Err(bad());
    }
    let mut rows = Vec::new();
    for line in std::str::from_utf8(batch).map_err(err)?.split_terminator('\n') {
        if rows.len() >= 1024 {
            return Err(bad());
        }
        let mut f = line.splitn(3, '\t');
        let id = f.next().ok_or_else(bad)?;
        let order: u64 = f.next().ok_or_else(bad)?.parse().map_err(err)?;
        let body = f.next().ok_or_else(bad)?;
        if id.is_empty() || order == 0 || body.is_empty() {
            return Err(bad());
        }
        rows.push(PreparedPut::from_content(id, body.as_bytes(), order, "doc").map_err(err)?);
    }
    if rows.is_empty() {
        return Err(bad());
    }
    Ok(rows)
}
impl Compartment {
    /// How many WAL checkpoint slots did not authenticate when this compartment was opened. The other one
    /// carried the recovery; a number above zero is worth looking into.
    pub fn degraded_slots(&self) -> u8 {
        self.degraded_slots
    }
    pub fn put_many(&mut self, batch: &[u8]) -> R<u64> {
        if self.failed {
            return Err(WalFault::WriterFenced.error());
        }
        if batch.starts_with(ranked::MAGIC) {
            return Err(bad());
        }
        self.commit_rows(batch)
    }
    fn commit_rows(&mut self, batch: &[u8]) -> R<u64> {
        Ok(self.strict(&[batch])?[0])
    }
    pub fn search(&self, q: &str, limit: usize) -> R<Vec<String>> {
        if self.failed {
            return Err(WalFault::WriterFenced.error());
        }
        // Before the arguments: a ranked-only handle cannot search whatever it is asked.
        let live = self
            .live
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "search needs a handle with a plain index"))?;
        if q.trim().is_empty() || !(1..=100).contains(&limit) {
            return Err(bad());
        }
        let terms = q.split_whitespace().collect::<Vec<_>>();
        let page = live
            .cut()?
            .search(&Context::background(), &terms, "", limit)
            .map_err(err)?;
        Ok(page.results.into_iter().map(|x| x.key).collect())
    }
    pub fn flush(&mut self) -> R<()> {
        if self.failed {
            return Err(WalFault::WriterFenced.error());
        }
        self.failed = true;
        if let Some(live) = self.live.as_ref() {
            live.cut()?;
        }
        if let Some(r) = self.root26.as_mut() {
            let scratch = lifecycle::scratch(&self.scratch, &self.base, &self.key)?;
            r.save(&self.key, &self.state, scratch)?;
        }
        self.failed = false;
        Ok(())
    }
}
#[test]
fn isolation18() -> R<()> {
    let path = std::env::temp_dir().join(format!("test18-{}", u(&random::<8>()?)));
    let v = Vault::open(&path)?;
    let _cleanup = Temp(path);
    assert!(v.compartment("x", &[4; 31]).is_err());
    let mut a = v.compartment("a", &[4; 32])?;
    assert!(v.compartment("a", &[4; 32]).is_err());
    assert!(a.put_many(b"lab/doc/k\t1\talpha\nbad\n").is_err());
    assert_eq!(a.put_many(b"lab/doc/k\t1\talpha\n")?, 1);
    assert!(v.compartment("b", &[4; 32])?.search("alpha", 1)?.is_empty());
    a.put_many(b"lab/doc/k\t2\tbeta\n")?;
    a.flush()?;
    drop(a);
    assert!(v.compartment("a", &[5; 32]).is_err());
    let a = v.compartment("a", &[4; 32])?;
    assert!(a.search("alpha", 1)?.is_empty());
    assert_eq!(a.search("beta", 1)?, ["lab/doc/k"]);
    Ok(())
}

use std::sync::{
    mpsc::{sync_channel, SyncSender},
    Arc,
};
enum Request {
    Group(Vec<PreparedPut>),
    Barrier(SyncSender<Arc<LiveCut>>),
}
struct Projection {
    tx: Option<SyncSender<Request>>,
    worker: std::sync::Mutex<Option<std::thread::JoinHandle<R<()>>>>,
    reader: Option<Arc<LiveCut>>,
}
fn worker_failure(handle: std::thread::JoinHandle<R<()>>) -> io::Error {
    match handle.join() {
        Ok(Err(e)) => e,
        Ok(Ok(())) => io::Error::other("projection stopped before acknowledgement"),
        Err(p) => std::panic::resume_unwind(p),
    }
}
impl Projection {
    fn reader(path: &Path) -> R<Self> {
        let cut = WaveLab::read27(path).map_err(err)?;
        Ok(Self {
            tx: None,
            worker: Default::default(),
            reader: Some(cut),
        })
    }
    fn failure(&self) -> io::Error {
        let handle = self.worker.lock().unwrap_or_else(|p| p.into_inner()).take();
        handle.map(worker_failure).unwrap_or_else(bad)
    }
    fn new(path: PathBuf, restored: bool) -> R<Self> {
        let (tx, rx) = sync_channel(4);
        let (ready, init) = sync_channel(0);
        let worker = std::thread::Builder::new()
            .name("vault-projection".into())
            .spawn(move || -> R<()> {
                let ctx = Context::background();
                let mut live = if restored {
                    WaveLab::restored26(&path, &ctx)
                } else {
                    WaveLab::new(&path, &ctx)
                }
                .map_err(err)?;
                live.configure4213("cap15").map_err(err)?;
                ready.send(()).map_err(err)?;
                let mut pending = Vec::with_capacity(8);
                let mut dirty = false;
                let mut seed = 0;
                while let Ok(req) = rx.recv() {
                    let reply = match req {
                        Request::Group(rows) => {
                            pending.push(rows);
                            dirty = true;
                            if pending.len() < 8 {
                                continue;
                            }
                            None
                        }
                        Request::Barrier(ret) => Some(ret),
                    };
                    if dirty {
                        let drain = reply.is_some();
                        live.wave(&ctx, pending.drain(..), |_, _| {}, |_| {}, 4, 12288, drain)
                            .map_err(err)?;
                        if drain {
                            live.settle_sdk19(&mut seed).map_err(err)?;
                            dirty = false;
                        }
                    }
                    if let Some(ret) = reply {
                        ret.send(live.snapshot19().map_err(err)?).map_err(|_| bad())?;
                    }
                }
                // The WAL is durable. An unobserved tail needs no scratch flush on close.
                Ok(())
            })?;
        if init.recv().is_err() {
            return Err(worker_failure(worker));
        }
        Ok(Self {
            tx: Some(tx),
            worker: std::sync::Mutex::new(Some(worker)),
            reader: None,
        })
    }
    fn push(&self, rows: Vec<PreparedPut>) -> R<()> {
        if rows.is_empty() {
            return Ok(());
        }
        self.tx
            .as_ref()
            .ok_or_else(bad)?
            .send(Request::Group(rows))
            .map_err(|_| self.failure())
    }
    fn cut(&self) -> R<Arc<LiveCut>> {
        if let Some(v) = &self.reader {
            return Ok(v.clone());
        }
        let (tx, rx) = sync_channel(0);
        self.tx
            .as_ref()
            .ok_or_else(bad)?
            .send(Request::Barrier(tx))
            .map_err(|_| self.failure())?;
        rx.recv().map_err(|_| self.failure())
    }
}
impl Drop for Projection {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(handle) = self.worker.get_mut().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn sdk19_barriers_and_wal_only() -> R<()> {
    let path = std::env::temp_dir().join(format!("sdk19-{}", u(&random::<8>()?)));
    let v = Vault::open(&path)?;
    let _cleanup = Temp(path);
    let mut a = v.compartment_with_persistence("x", &[3; 32], Some(false))?;
    for n in 1..=16 {
        a.put_many(format!("lab/doc/k\t{n}\tvalue{n}\n").as_bytes())?;
    }
    assert_eq!(a.search("value16", 1)?, ["lab/doc/k"]);
    assert!(a.search("value1", 1)?.is_empty());
    a.flush()?;
    a.put_many(b"lab/doc/k\t17\tfinal\n")?;
    drop(a);
    assert_eq!(
        dostoevsky_core::goos::read_dir(&v.0)
            .map_err(std::io::Error::from)?
            .len(),
        2
    );
    let a = v.compartment_with_persistence("x", &[3; 32], Some(false))?;
    assert_eq!(a.search("final", 1)?, ["lab/doc/k"]);
    assert!(a.search("value16", 1)?.is_empty());
    Ok(())
}
mod stream20;
pub use stream20::{Next, Stream};

#[test]
fn relative_sdk_scope() -> R<()> {
    let dir = PathBuf::from(format!("relative24-{:x}", u(&random::<8>()?)));
    let vault = Vault::open(&dir)?;
    let _cleanup = Temp(dir);
    let mut c = vault.compartment("lab", &[65; 32])?;
    c.put_many(b"lab/doc/k\t1\tblue sky\n")?;
    c.flush()?;
    assert_eq!(c.search("blue", 1)?, ["lab/doc/k"]);
    Ok(())
}

impl Drop for Compartment {
    fn drop(&mut self) {
        if !self.failed && self.root26.as_ref().is_some_and(|r| r.through != self.state.seq) {
            let _ = self.flush();
        }
    }
}
#[test]
fn worker_error_and_panic27() {
    let e = worker_failure(std::thread::spawn(|| Err(io::Error::from_raw_os_error(22))));
    assert_eq!(e.raw_os_error(), Some(22));
    let p = std::panic::catch_unwind(|| worker_failure(std::thread::spawn(|| panic!("worker27")))).unwrap_err();
    assert_eq!(p.downcast_ref::<&str>(), Some(&"worker27"));
}
#[test]
fn lazy_reopen_then_write27() -> R<()> {
    let dir = std::env::temp_dir().join(format!("lazy27-{:x}", u(&random::<8>()?)));
    let v = Vault::open(&dir)?;
    let _clean = Temp(dir);
    let mut w = v.compartment_with_persistence("one", &[3; 32], Some(true))?;
    w.put_many(b"lab/doc/k\t1\toldterm\n")?;
    w.flush()?;
    drop(w);
    let mut c = v.compartment("one", &[3; 32])?;
    assert!(c.live.as_ref().unwrap().tx.is_none());
    assert_eq!(c.search("oldterm", 1)?, ["lab/doc/k"]);
    c.put_many(b"lab/doc/k\t2\tnewterm\n")?;
    assert!(c.live.as_ref().unwrap().tx.is_some());
    c.flush()?;
    drop(c);
    let c = v.compartment("one", &[3; 32])?;
    assert!(c.live.as_ref().unwrap().tx.is_none());
    assert!(c.search("oldterm", 1)?.is_empty());
    assert_eq!(c.search("newterm", 1)?, ["lab/doc/k"]);
    Ok(())
}

#[test]
fn persistent_default_and_disposable_override28() -> R<()> {
    let path = std::env::temp_dir().join(format!("default28-{}", u(&random::<8>()?)));
    let v = Vault::open(&path)?;
    let _clean = Temp(path);
    let mut a = v.compartment("one", &[1; 32])?;
    assert!(a.root26.is_some());
    a.put_many(b"lab/doc/k\t1\tfirst\n")?;
    a.flush()?;
    drop(a);
    let mut b = v.compartment_with_persistence("one", &[1; 32], Some(false))?;
    assert!(b.root26.is_none());
    b.put_many(b"lab/doc/k\t2\tsecond\n")?;
    drop(b);
    let c = v.compartment("one", &[1; 32])?;
    assert_eq!(c.search("second", 1)?, ["lab/doc/k"]);
    assert!(c.search("first", 1)?.is_empty());
    Ok(())
}
