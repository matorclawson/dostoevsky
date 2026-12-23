//! Direct-mapped scratch pages. The file is sparse, unlinked immediately,
//! and valid only for this builder. No dirty page survives the operation.
use super::*;
const WORDS: usize = 1024;
struct Page {
    tag: usize,
    dirty: bool,
    words: Box<[u32; WORDS]>,
}
pub(super) struct Table {
    file: Option<File>,
    pages: Vec<Option<Page>>,
    len: usize,
    #[cfg(feature = "codec-probe")]
    io: [usize; 2],
}
impl Table {
    pub(super) fn new(root: &Path, name: &str, len: usize) -> Result<Self> {
        let cap = 1024;
        #[cfg(feature = "codec-probe")]
        let cap = if name.starts_with("live-") {
            std::env::var("LIVE_PAGES")
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(cap)
                .clamp(1, 1024)
        } else {
            cap
        };
        Self::with_pages(root, name, len, cap)
    }
    fn with_pages(root: &Path, name: &str, len: usize, cap: usize) -> Result<Self> {
        let count = len.div_ceil(WORDS);
        let file = if count > cap {
            let path = root.join(name);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(from_io(e)),
            }
            let f = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(from_io)?;
            fs::remove_file(path).map_err(from_io)?;
            f.set_len((count as u64).checked_mul(4096).ok_or_else(limit)?)
                .map_err(from_io)?;
            Some(f)
        } else {
            None
        };
        Ok(Self {
            len,
            #[cfg(feature = "codec-probe")]
            io: [0, 0],
            file,
            pages: (0..count.min(cap)).map(|_| None).collect(),
        })
    }
    fn word(&mut self, i: usize, write: bool) -> Result<&mut u32> {
        if i >= self.len {
            return Err(bad());
        }
        let tag = i / WORDS;
        let slot = tag % self.pages.len();
        let page = &mut self.pages[slot];
        if page.as_ref().is_none_or(|p| p.tag != tag) {
            let mut bytes = [0; 4096];
            let mut words = Box::new([0; WORDS]);
            if let Some(f) = &self.file {
                if let Some(p) = page.as_ref().filter(|p| p.dirty) {
                    for (b, w) in bytes.chunks_exact_mut(4).zip(p.words.iter()) {
                        b.copy_from_slice(&w.to_le_bytes());
                    }
                    #[cfg(feature = "codec-probe")]
                    {
                        self.io[1] += 1;
                    }
                    f.write_all_at(&bytes, p.tag as u64 * 4096).map_err(from_io)?;
                }
                #[cfg(feature = "codec-probe")]
                {
                    self.io[0] += 1;
                }
                f.read_exact_at(&mut bytes, tag as u64 * 4096).map_err(from_io)?;
                for (w, b) in words.iter_mut().zip(bytes.chunks_exact(4)) {
                    *w = u32::from_le_bytes(b.try_into().unwrap());
                }
            }
            *page = Some(Page {
                tag,
                dirty: false,
                words,
            });
        }
        let p = page.as_mut().unwrap();
        p.dirty |= write;
        Ok(&mut p.words[i % WORDS])
    }
    pub(super) fn get(&mut self, i: usize) -> Result<u32> {
        Ok(*self.word(i, false)?)
    }
    #[cfg(any(test, feature = "ordered-runs"))]
    pub(super) fn put(&mut self, i: usize, n: u32) -> Result<()> {
        *self.word(i, true)? = n;
        Ok(())
    }
    pub(super) fn set(&mut self, i: usize) -> Result<()> {
        *self.word(i / 32, true)? |= 1 << (i % 32);
        Ok(())
    }
    #[cfg(all(feature = "native-live", not(feature = "disk-live")))]
    pub(super) fn has(&mut self, i: usize) -> Result<bool> {
        Ok(self.get(i / 32)? & (1 << (i % 32)) != 0)
    }
}
#[test]
fn dirty_eviction() {
    let root = std::env::temp_dir();
    let mut m = Table::with_pages(&root, &format!("dost-spill-{}", std::process::id()), 4097, 1).unwrap();
    for i in [0, 1024, 2048, 4096] {
        m.put(i, i as u32 + 1).unwrap();
    }
    for i in [1024, 4096, 2048, 0] {
        assert_eq!(m.get(i).unwrap(), i as u32 + 1)
    }
    assert!(m.get(4097).is_err());
}

#[cfg(feature = "codec-probe")]
impl Drop for Table {
    fn drop(&mut self) {
        if self.file.is_some() && std::env::var_os("LIVE_TRACE").is_some() {
            eprintln!(
                "scratch pages={} reads={} writes={}",
                self.pages.len(),
                self.io[0],
                self.io[1]
            );
        }
    }
}
