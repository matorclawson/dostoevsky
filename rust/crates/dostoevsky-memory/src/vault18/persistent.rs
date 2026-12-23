//! Opt-in lab checkpoint. Only the authoritative WAL acknowledges writes.
use super::*;
use crate::index::segments::pages;
const SLOT: u64 = 16384;
const LIMIT: u64 = 16 << 20;
pub(super) struct Root {
    pub path: PathBuf,
    pub generation: u64,
    pub through: u64,
}
impl Root {
    pub fn exists(base: &Path, key: &Key) -> R<bool> {
        let id = derive(key, &[0; 16], b"sdk26.checkpoint-directory")?;
        base.join(format!(".proj26-{}", dostoevsky_format::sha256::hex(&id)))
            .join("PROJECTION.ROOT")
            .try_exists()
    }
    pub fn new(base: &Path, key: &Key) -> R<Self> {
        let id = derive(key, &[0; 16], b"sdk26.checkpoint-directory")?;
        let path = base.join(format!(".proj26-{}", dostoevsky_format::sha256::hex(&id)));
        if !path.try_exists()? {
            fs::DirBuilder::new().mode(0o700).create(&path)?;
            File::open(base)?.sync_all()?;
        }
        if !fs::symlink_metadata(&path)?.is_dir() {
            return Err(bad());
        }
        Ok(Self {
            path,
            generation: 0,
            through: 0,
        })
    }
    fn file(&self) -> R<File> {
        let p = self.path.join("PROJECTION.ROOT");
        if p.try_exists()? && !fs::symlink_metadata(&p)?.is_file() {
            return Err(bad());
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(p)
    }
    fn load(&self, f: &File, key: &Key, i: u64, state: &State) -> R<(u64, State, Vec<u8>)> {
        let raw = read(f, i * SLOT, SLOT as usize)?;
        let salt: Salt = raw[..16].try_into().unwrap();
        let c = cipher(key, &salt, b"sdk26.root")?;
        let p = open(&c, 0, &i.to_be_bytes(), raw[16..].to_vec())?;
        let generation = u(&p);
        let seq = u(&p[8..]);
        let end = u(&p[16..]);
        let head = p[24..56].try_into().unwrap();
        if generation == 0 || generation % 2 != i || seq == 0 || seq > state.seq || end > state.end {
            return Err(bad());
        }
        let folder = self.path.join(i.to_string());
        if !fs::symlink_metadata(&folder)?.is_dir() {
            return Err(bad());
        }
        let path = folder.join("inventory");
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file() || meta.len() > LIMIT {
            return Err(bad());
        }
        let bytes = fs::read(path)?;
        if hash(&bytes) != p[56..88] {
            return Err(bad());
        }
        let b = open(&c, 1, &p[..56], bytes)?;
        Ok((
            generation,
            State {
                seq,
                end,
                head,
                ..State::empty()
            },
            b,
        ))
    }
    pub fn restore(&mut self, file: &File, key: &Key, state: &State, dir: &Path) -> R<Projection> {
        let f = self.file()?;
        let (generation, start, b) = (0..2)
            .filter_map(|i| self.load(&f, key, i, state).ok())
            .max_by_key(|r| r.0)
            .ok_or_else(bad)?;
        self.generation = generation;
        let through = start.seq;
        pages::thaw26(dir, &self.path.join((generation % 2).to_string()), &b)?;
        let live = if start.seq == state.seq {
            if start.head != state.head || start.end != state.end {
                return Err(bad());
            }
            Projection::reader(dir)?
        } else {
            Projection::new(dir.into(), true)?
        };
        let r = replay_scan(
            false,
            |scope, body| {
                if scope != 0 {
                    return Err(bad());
                }
                live.push(decode(body)?)
            },
            file,
            key,
            start,
            false,
        )?;
        if r.incomplete != 0 || (r.state.seq, r.state.head, r.state.end) != (state.seq, state.head, state.end) {
            return Err(bad());
        }
        live.cut()?;
        self.generation = generation;
        self.through = through;
        Ok(live)
    }
    pub fn save(&mut self, key: &Key, s: &State, dir: &Path) -> R<()> {
        if self.through == s.seq {
            return Ok(());
        }
        let generation = self.generation.checked_add(1).ok_or_else(bad)?;
        let i = generation % 2;
        let folder = self.path.join(i.to_string());
        if folder.try_exists()? {
            if !fs::symlink_metadata(&folder)?.is_dir() {
                return Err(bad());
            }
            dostoevsky_core::goos::remove_all(&folder)?;
            super::durable30::hook("retired")?;
        }
        fs::DirBuilder::new().mode(0o700).create(&folder)?;
        let b = pages::freeze26(dir, &folder)?;
        if b.is_empty() || b.len() + 16 > LIMIT as usize {
            return Err(bad());
        }
        let salt = random()?;
        let c = cipher(key, &salt, b"sdk26.root")?;
        let mut p = generation.to_be_bytes().to_vec();
        p.extend(s.seq.to_be_bytes());
        p.extend(s.end.to_be_bytes());
        p.extend(s.head);
        let bytes = seal(&c, 1, &p, b)?;
        let inv = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(folder.join("inventory"))?;
        inv.write_all_at(&bytes, 0)?;
        inv.sync_all()?;
        File::open(&folder)?.sync_all()?;
        p.extend(hash(&bytes));
        p.resize(SLOT as usize - 32, 0);
        let f = self.file()?;
        File::open(&self.path)?.sync_all()?;
        let enc = seal(&c, 0, &i.to_be_bytes(), p)?;
        f.write_all_at(&[&salt[..], &enc].concat(), i * SLOT)?;
        f.sync_all()?;
        self.generation = generation;
        self.through = s.seq;
        Ok(())
    }
}

#[test]
fn two_slots_retain_prior_cut_and_replay_tail() -> R<()> {
    let d = std::env::temp_dir().join(format!("checkpoint26-{:x}", u(&random::<8>()?)));
    let v = Vault::open(&d)?;
    let _clean = Temp(d.clone());
    let mut c = v.compartment("demo", &[1; 32])?;
    c.root26 = Some(Root::new(&d, &c.key)?);
    for n in 1..=2 {
        c.put_many(format!("lab/doc/k\t{n}\tterm{n}\n").as_bytes())?;
        c.flush()?;
    }
    let mut root = c.root26.take().unwrap();
    root.file()?.write_all_at(&[0; 32], 0)?;
    let dir = lifecycle::prepare(&d, &c.key, false)?;
    fs::create_dir(&dir)?;
    let _session = Temp(dir.clone());
    let _mount = pages::mount(&dir, &c.key)?;
    let restored = root.restore(&c.file, &c.key, &c.state, &dir)?;
    assert_eq!(root.through, 1);
    let cut = restored.cut()?;
    for (term, n) in [("term1", 0), ("term2", 1)] {
        assert_eq!(
            cut.search(&Context::background(), &[term], "", 10)
                .map_err(err)?
                .results
                .len(),
            n
        );
    }
    Ok(())
}

// Authenticate the header before considering an inventory disposable.
pub(super) fn check_floor(base: &Path, key: &Key, s: &State) -> R<()> {
    if !Root::exists(base, key)? {
        return Ok(());
    }
    let root = Root::new(base, key)?;
    let f = File::open(root.path.join("PROJECTION.ROOT"))?;
    for i in 0..2u64 {
        if f.metadata()?.len() < (i + 1) * SLOT {
            continue;
        }
        let raw = read(&f, i * SLOT, SLOT as usize)?;
        let c = cipher(key, raw[..16].try_into().unwrap(), b"sdk26.root")?;
        if let Ok(p) = open(&c, 0, &i.to_be_bytes(), raw[16..].to_vec()) {
            let seq = u(&p[8..]);
            let end = u(&p[16..]);
            if seq > s.seq || end > s.end {
                return Err(WalFault::WalTruncatedBelowCheckpoint {
                    expected_seq: seq,
                    observed_seq: Some(s.seq),
                    expected_end: end,
                    observed_bytes: s.end,
                }
                .error());
            }
            if seq == s.seq && (end != s.end || p[24..56] != s.head) {
                return Err(WalFault::HistoryDiverged.error());
            }
        }
    }
    Ok(())
}
