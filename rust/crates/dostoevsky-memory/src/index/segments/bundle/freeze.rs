//! Pins are scoped to a local, single-owner writer. No hard links or source copies.
use super::*;
use std::sync::Mutex;

#[derive(Default)]
struct Lease {
    users: usize,
    retired: bool,
}
static FILES: Mutex<BTreeMap<(PathBuf, u64, u64), Lease>> = Mutex::new(BTreeMap::new());

pub(in crate::index::segments) fn retire(path: impl AsRef<Path>) -> io::Result<()> {
    let p = path.as_ref();
    let mut files = FILES.lock().unwrap();
    if !files.is_empty() {
        let m = fs::symlink_metadata(p)?;
        if let Some(pin) = files.get_mut(&(p.to_owned(), m.dev(), m.ino())) {
            pin.retired = true;
            return Ok(());
        }
    }
    fs::remove_file(p)
}
#[derive(Default)]
struct Pins(Vec<(PathBuf, u64, u64)>);
impl Pins {
    fn add(&mut self, path: &Path) -> Result<()> {
        let mut files = FILES.lock().unwrap();
        let m = fs::symlink_metadata(path).map_err(from_io)?;
        require(m.is_file() && m.nlink() == 1)?;
        let k = (path.to_owned(), m.dev(), m.ino());
        files.entry(k.clone()).or_default().users += 1;
        self.0.push(k);
        Ok(())
    }
}
impl Drop for Pins {
    fn drop(&mut self) {
        let mut files = FILES.lock().unwrap();
        for k in &self.0 {
            let lease = files.get_mut(k).unwrap();
            lease.users -= 1;
            if lease.users == 0 {
                if lease.retired && fs::symlink_metadata(&k.0).is_ok_and(|m| m.dev() == k.1 && m.ino() == k.2) {
                    let _ = fs::remove_file(&k.0);
                }
                files.remove(k);
            }
        }
    }
}
struct Captured {
    dir: PathBuf,
    roots: BTreeMap<String, Arc<RootBytes>>,
}
pub struct FrozenExport {
    captured: Option<Captured>,
    head: Snapshot,
    parts: BTreeMap<String, Part>,
    logs: journal::Logs,
    _pins: Pins,
}
pub struct PreCopy {
    owner: Arc<()>,
    dir: PathBuf,
    head: Snapshot,
}
pub struct PreparedExport {
    owner: Arc<()>,
    ticket: FrozenExport,
}
impl LiveStore {
    pub fn begin_precopy(&mut self) -> Result<PreCopy> {
        self.flush()?;
        self.try_precopy()
    }
    /// Optimistic fast path for a previously settled writer. On skew retry with begin_precopy.
    pub fn try_precopy(&self) -> Result<PreCopy> {
        Ok(PreCopy {
            owner: self.owner.clone(),
            dir: self.dir.clone(),
            head: self.writer.cut_for_bundle()?,
        })
    }
    pub fn finish_precopy(&self, p: PreparedExport) -> Result<FrozenExport> {
        if !Arc::ptr_eq(&self.owner, &p.owner) || p.ticket.head.token() != self.writer.cut_for_bundle()?.token() {
            return Err(invalid("precopy owner or journal cut changed"));
        }
        Ok(p.ticket)
    }

    /// Settle the writer's own projections before taking an immutable ticket.
    /// No private store, historical reconstruction or prior bundle required.
    /// Raw, nonempty, append-only stores only. Keep the writer owner open.
    pub fn freeze_export(&mut self) -> Result<FrozenExport> {
        if !self.settled {
            self.flush()?;
        }
        let head = self.writer.cut_for_bundle()?;
        require(head.count > 0)?;
        let root = self.dir.join(".dostoevsky-memory/segments-v1");
        let mut pins = Pins::default();
        let mut roots = BTreeMap::new();
        // Capture mutable roots now. Derive guides and canonical manifests after release.
        for n in ["DELTA", "MANIFEST", "FORWARD-NEXT"] {
            let path = root.join(n);
            let mut bytes = vec![];
            file(&path)?
                .take(16 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(from_io)?;
            require(bytes.len() <= 16 * 1024 * 1024)?;
            roots.insert(logical(&root, &path)?, Arc::new(RootBytes(bytes)));
        }
        for path in self.writer.export_paths(&root)? {
            pins.add(&path)?;
        }
        Ok(FrozenExport {
            captured: Some(Captured {
                dir: self.dir.clone(),
                roots,
            }),
            head,
            parts: BTreeMap::new(),
            logs: journal::Logs::capture(&self.dir)?,
            _pins: pins,
        })
    }
}
impl PreCopy {
    /// Can run outside the writer barrier. A racing change requires retry.
    pub fn prepare(self) -> Result<PreparedExport> {
        let (head, mut parts) = projection_parts(&self.dir)?;
        require(head.count > 0 && head.token() == self.head.token())?;
        let mut pins = Pins::default();
        for (name, p) in &mut parts {
            if let Part::Disk(path) = p {
                if name == "live/forward/FORWARD-NEXT" {
                    *p = Part::Bytes(fs::read(path).map_err(from_io)?)
                } else {
                    pins.add(path)?;
                }
            }
        }
        Ok(PreparedExport {
            owner: self.owner,
            ticket: FrozenExport {
                captured: None,
                head,
                parts,
                logs: journal::Logs::capture(&self.dir)?,
                _pins: pins,
            },
        })
    }
}
impl FrozenExport {
    pub fn export(mut self, out: &Path, id: &str, g: u64) -> Result<String> {
        require(
            g != 0
                && !id.is_empty()
                && id.len() <= 128
                && id.bytes().all(|x| x.is_ascii_alphanumeric() || b"_-".contains(&x)),
        )?;
        if let Some(c) = self.captured.take() {
            let (head, parts) = projected(&c.dir, Some(&c.roots))?;
            require(head.token() == self.head.token())?;
            self.parts = parts;
        }
        self.logs.collect(&self.head, &mut self.parts)?;
        finish_export(out, id, g, &self.head, self.parts)
    }
}
#[test]
fn two_tickets_survive_roll_and_retirement() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("freeze-roll");
    let mut w = LiveStore::open(&dir.join("native"))?;
    w.put_auto("item", b"friday", None, "doc")?;
    let stale = w.begin_precopy()?.prepare()?;
    let a = w.freeze_export()?;
    let b = w.freeze_export()?;
    drop(a);
    let t = std::thread::spawn(move || b);
    for i in 0..20 {
        let mut bytes = vec![b' '; 500000];
        bytes[..8].copy_from_slice(format!("{i:08}").as_bytes());
        w.put_auto("item", &bytes, None, "doc")?;
        w.flush()?;
    }
    assert!(w.finish_precopy(stale).is_err());
    let p = dir.join("frozen.dost");
    let pin = t.join().unwrap().export(&p, "team", 2)?;
    let s = SnapshotFile::open_readonly(&p, Some(&pin))?;
    s.verify_all()?;
    assert_eq!(s.a.head.count, 1);
    assert_eq!(s.mount()?.live(&["friday"], 1)?.results.len(), 1);
    drop(w);
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}

#[test]
fn freeze_ignores_orphan_and_reader_rejects_replaced_root() -> Result<()> {
    let dir = crate::index::tests::temp_store_dir("exact-freeze");
    let mut w = LiveStore::open(&dir)?;
    w.put_auto("a", b"test", None, "doc")?;
    w.flush()?;
    let root = dir.join(".dostoevsky-memory/segments-v1");
    let orphan = root.join("view-ffffffffffffffff.kv");
    fs::write(&orphan, b"unused").map_err(from_io)?;
    let ticket = w.freeze_export()?;
    assert!(!ticket._pins.0.iter().any(|(p, _, _)| p == &orphan));
    drop(ticket);
    drop(w);
    let view = NativeView::open(&dir)?;
    assert!(view.current_at(&dir));
    fs::copy(root.join("DELTA"), root.join("copy")).map_err(from_io)?;
    fs::rename(root.join("copy"), root.join("DELTA")).map_err(from_io)?;
    assert!(!view.current_at(&dir));
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}
