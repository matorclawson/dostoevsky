//! A checkpoint descriptor is embedded in the owning manifest. No independent
//! CURRENT pointer. New files are synced before returning their references.
use super::*;
use crate::errors::Result as NodeResult;
use crate::node::{from_seg, Node, Partition};
use std::os::unix::fs::MetadataExt;

#[derive(Debug, Clone, Copy)]
pub(super) struct Saved {
    inode: u64,
    metadata_crc: u64,
    words: usize,
}
fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid route checkpoint")
}
fn word_in(bytes: &mut &[u8]) -> io::Result<u64> {
    let (v, rest) = bytes.split_at_checked(8).ok_or_else(bad)?;
    *bytes = rest;
    Ok(le64(v))
}
fn path(root: &Path, ino: u64) -> PathBuf {
    root.join(format!("route-{ino:016x}.bin"))
}
// The upper bit distinguishes indexed filters from legacy monolithic CRCs.
// The manifest binds fences and the page-CRC vector. No negative answer
// is accepted until the corresponding immutable filter page verifies.
const PAGED: u64 = 1 << 63;
#[derive(Debug)]
pub(super) struct Paged {
    start: u64,
    pub(super) words: usize,
    pages: Vec<(u32, std::sync::OnceLock<Box<[u8]>>)>,
}
impl Paged {
    pub(super) fn maybe(&self, f: &RouteFile, h: u64) -> io::Result<bool> {
        let off = word(h, self.words) * 8;
        let i = off / PAGE;
        let (crc, slot) = &self.pages[i];
        if slot.get().is_none() {
            let mut page = vec![0; PAGE.min(self.words * 8 - i * PAGE)];
            f.read_exact_at(&mut page, self.start + (i * PAGE) as u64)?;
            if crc32c::checksum(&page) != *crc {
                return Err(bad());
            }
            let _ = slot.set(page.into_boxed_slice());
        }
        Ok(le64(&slot.get().unwrap()[off % PAGE..]) & bits(h) == bits(h))
    }
}
impl Run {
    fn persist(&mut self, root: &Path) -> io::Result<Saved> {
        if let Some(s) = self.saved {
            return Ok(s);
        }
        let tmp = root.join("route-staging");
        let _ = std::fs::remove_file(&tmp);
        let mut file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(&tmp)?;
        let mut buf = vec![0; 256 * 1024];
        let end = self.fences.len() * PAGE;
        for pos in (0..end).step_by(buf.len()) {
            let len = buf.len().min(end - pos);
            self.file.read_exact_at(&mut buf[..len], pos as u64)?;
            file.write_all(&buf[..len])?;
        }
        let mut crc = 0;
        let mut checks = Vec::new();
        for chunk in self.fences.chunks(8192) {
            buf.clear();
            for n in chunk {
                buf.extend(n.to_le_bytes())
            }
            crc = crc32c::update(crc, &buf);
            file.write_all(&buf)?;
        }
        for chunk in self.bloom.chunks(PAGE / 8) {
            buf.clear();
            for n in chunk {
                buf.extend(n.to_le_bytes())
            }
            checks.extend(crc32c::checksum(&buf).to_le_bytes());
            file.write_all(&buf)?;
        }
        file.write_all(&checks)?;
        crc = crc32c::update(crc, &checks);
        file.sync_all()?;
        let inode = file.metadata()?.ino();
        std::fs::rename(&tmp, path(root, inode))?;
        let saved = Saved {
            inode,
            metadata_crc: PAGED | crc as u64,
            words: self.bloom.len(),
        };
        self.saved = Some(saved);
        Ok(saved)
    }
    fn restore(root: &Path, s: Saved, rows: usize, level: usize) -> io::Result<Self> {
        let file = File::open(path(root, s.inode))?;
        let meta = file.metadata()?;
        let pages = rows.div_ceil(ROWS);
        let indexed = s.metadata_crc & PAGED != 0;
        let extra = if indexed { s.words.div_ceil(PAGE / 8) * 4 } else { 0 };
        if pages > 1 << 26
            || s.words > FILTER_LIMIT / 8
            || meta.ino() != s.inode
            || meta.len() != (pages * PAGE + (pages + s.words) * 8 + extra) as u64
        {
            return Err(bad());
        }
        let mut pos = (pages * PAGE) as u64;
        let mut crc = 0;
        let mut read_words = |n: usize| -> io::Result<Vec<u64>> {
            let mut out = Vec::with_capacity(n);
            let mut buf = [0; 65536];
            while out.len() < n {
                let len = buf.len().min((n - out.len()) * 8);
                file.read_exact_at(&mut buf[..len], pos)?;
                pos += len as u64;
                crc = crc32c::update(crc, &buf[..len]);
                out.extend(buf[..len].chunks_exact(8).map(le64));
            }
            Ok(out)
        };
        let fences = read_words(pages)?;
        let bloom = if indexed { vec![] } else { read_words(s.words)? };
        let paged = if extra > 0 {
            let mut checks = vec![0; extra];
            file.read_exact_at(&mut checks, pos + s.words as u64 * 8)?;
            crc = crc32c::update(crc, &checks);
            Some(Paged {
                start: pos,
                words: s.words,
                pages: checks.chunks_exact(4).map(|b| (le32(b), Default::default())).collect(),
            })
        } else {
            None
        };
        if crc as u64 != (s.metadata_crc & !PAGED) || !fences.is_sorted() {
            return Err(bad());
        }
        Ok(Self {
            saved: indexed.then_some(s),
            paged,
            file: if indexed
                && std::fs::read_to_string("/proc/self/limits")
                    .ok()
                    .and_then(|s| {
                        s.lines()
                            .find(|l| l.starts_with("Max open files "))
                            .and_then(|l| l.split_whitespace().nth(3)?.parse::<u64>().ok())
                    })
                    .is_some_and(|n| n <= 128)
            {
                RouteFile::Paged(path(root, s.inode), meta.dev(), meta.ino(), meta.len())
            } else {
                RouteFile::Open(file)
            },
            fences,
            bloom,
            absent: vec![],
            rows,
            level,
        })
    }
}
impl SegLog {
    pub(crate) fn save_routes(&mut self, root: &Path, p: &Partition) -> Result<(u64, Vec<u8>, Vec<u64>)> {
        self.finish_packing()?;
        if self.ids.is_empty() || (!self.route_filters && self.ids.len() < 16) {
            return Ok(Default::default());
        }
        self.extend_directory()?;
        let pid = self.state.pid(&p.key()).ok_or_else(bad)?;
        let cut = self.idx.as_ref().ok_or_else(bad)?.first(pid);
        let mut words = vec![self.ids.len() as u64, cut];
        for &id in &self.ids {
            words.push(id);
            words.extend(seg_identity(&self.dir, id)?);
        }
        let mut keep = vec![];
        for run in &mut self.directory.runs {
            let s = run.persist(root)?;
            words.extend([
                run.rows as u64,
                run.level as u64,
                s.inode,
                s.metadata_crc,
                s.words as u64,
            ]);
            keep.push(s.inode);
        }
        File::open(root)?.sync_all()?;
        Ok((cut, words.into_iter().flat_map(u64::to_le_bytes).collect(), keep))
    }
    pub(crate) fn load_routes(&mut self, root: &Path, cut: u64, mut b: &[u8]) -> Result<()> {
        let covered = word_in(&mut b)? as usize;
        if covered > self.ids.len() || word_in(&mut b)? != cut {
            return Err(bad().into());
        }
        for &id in &self.ids[..covered] {
            if word_in(&mut b)? != id {
                return Err(bad().into());
            }
            for expected in seg_identity(&self.dir, id)? {
                if word_in(&mut b)? != expected {
                    return Err(bad().into());
                }
            }
        }
        let mut descriptors = vec![];
        let mut n = 0usize;
        while !b.is_empty() {
            let rows = word_in(&mut b)? as usize;
            let level = word_in(&mut b)? as usize;
            if level >= 32 {
                return Err(bad().into());
            }
            n = n.checked_add(FAN.pow(level as u32)).ok_or_else(bad)?;
            let s = Saved {
                inode: word_in(&mut b)?,
                metadata_crc: word_in(&mut b)?,
                words: word_in(&mut b)? as usize,
            };
            descriptors.push((s, rows, level));
        }
        if n != covered {
            return Err(bad().into());
        }
        let mut budget = FILTER_LIMIT;
        let mut runs = Vec::new();
        for (s, rows, level) in descriptors.into_iter().rev() {
            let mut r = Run::restore(root, s, rows, level)?;
            r.admit(&mut budget);
            runs.push(r);
        }
        runs.reverse();
        self.directory.finish(true)?;
        self.directory.runs = runs;
        self.directory.covered = covered;
        self.extend_directory()
    }
}
impl Node {
    #[doc(hidden)]
    pub fn background_routes(&self) -> NodeResult<()> {
        let n = self.read_lock();
        let mut log = n.seg().ok_or_else(crate::node::invalid)?;
        log.directory.background = true;
        Ok(())
    }
    #[doc(hidden)]
    pub fn drain_routes(&self) -> NodeResult<()> {
        let n = self.read_lock();
        let mut log = n.seg().ok_or_else(crate::node::invalid)?;
        log.extend_directory().map_err(from_seg)?;
        log.directory.finish(true).map_err(crate::node::from_io)
    }
    /// For owners that checkpoint full-window routing. Existing hints stay intact.
    #[doc(hidden)]
    pub fn use_route_filters(&self) {
        if let Some(mut log) = self.read_lock().seg() {
            log.route_filters = true;
        }
    }
    #[doc(hidden)]
    pub fn segmented_bytes(&self) -> NodeResult<u64> {
        let n = self.read_lock();
        let log = n.seg().ok_or_else(crate::node::invalid)?;
        Ok(log.bytes as u64)
    }
    /// Stage immutable directory deltas for a caller-owned atomic checkpoint.
    #[doc(hidden)]
    pub fn checkpoint_routes(&self, root: &Path, p: &Partition) -> NodeResult<(u64, Vec<u8>, Vec<u64>)> {
        let n = self.read_lock();
        n.check_stream(p)?;
        let mut log = n.seg().ok_or_else(crate::node::invalid)?;
        log.save_routes(root, p).map_err(from_seg)
    }
    /// Restore only a verified manifest descriptor for this store.
    #[doc(hidden)]
    pub fn restore_routes(&self, root: &Path, cut: u64, bytes: &[u8]) -> NodeResult<()> {
        let n = self.read_lock();
        let mut log = n.seg().ok_or_else(crate::node::invalid)?;
        log.load_routes(root, cut, bytes).map_err(from_seg)
    }
}

#[test]
fn directory_checkpoint_checks_lazy_negative_pages() {
    let root = std::env::temp_dir().join(format!(
        "route-crc-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    crate::goos::mkdir_all(&root).unwrap();
    let mut run = Run::build(&root, 0, 1, || Ok((7, 43))).unwrap();
    let saved = run.persist(&root).unwrap();
    let loaded = Run::restore(&root, saved, 1, 0).unwrap();
    let mut out = vec![];
    loaded.lookup(7, &mut out).unwrap();
    assert_eq!(out, [43]);
    let f = OpenOptions::new().write(true).open(path(&root, saved.inode)).unwrap();
    f.write_all_at(&[0; 8], (PAGE + 8) as u64).unwrap();
    let damaged = Run::restore(&root, saved, 1, 0).unwrap();
    assert!(damaged.lookup(7, &mut vec![]).is_err());
    assert!(damaged.lookup(8, &mut vec![]).is_err());
    crate::goos::remove_all(&root).unwrap();
}
