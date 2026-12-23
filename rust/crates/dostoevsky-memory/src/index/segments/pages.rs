//! Process-private encrypted scratch. Only the authenticated WAL survives reopen.
//! A scope lives until all projection workers have stopped. Logical names and
//! random file generations are held in memory. No disk header selects a key.
#![allow(dead_code, unused_imports)]
include!("../../crypto18.inc");
use dostoevsky_core::extent::{ExtentReader, Input};
use std::{
    io::{Read, Seek, SeekFrom, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};
const PAGE: u64 = 4096 - 12 - 16;
const FRAME: u64 = PAGE + 12 + 16;
struct Generation {
    secret: Key,
    salt: Salt,
    aead: LessSafeKey,
    domain: Key,
    state: Mutex<(u64, Vec<bool>)>,
}
struct Scope {
    aligned: bool,
    registrations: usize,
    key: Key,
    files: BTreeMap<PathBuf, Arc<Generation>>,
}
static MOUNTS: LazyLock<Mutex<BTreeMap<PathBuf, Scope>>> = LazyLock::new(Default::default);
pub(crate) struct Mount(PathBuf);
impl Drop for Mount {
    fn drop(&mut self) {
        MOUNTS.lock().unwrap().remove(&self.0);
    }
}
pub(crate) fn mount(dir: &Path, key: &Key) -> R<Mount> {
    let k = derive(key, &random()?, b"dost/sdk24/projection")?;
    let mut mounts = MOUNTS.lock().map_err(|_| bad())?;
    if mounts.contains_key(dir) {
        return Err(bad());
    }
    mounts.insert(
        dir.into(),
        Scope {
            aligned: false,
            registrations: 0,
            key: k,
            files: BTreeMap::new(),
        },
    );
    Ok(Mount(dir.into()))
}
pub fn align27(p: &Path) -> R<()> {
    scoped(p, |s| {
        s.aligned = true;
        Ok(())
    })
}
pub fn aligned27(p: &Path) -> bool {
    protected(p) && scoped(p, |s| Ok(s.aligned)).unwrap_or(false)
}
pub fn protected(p: &Path) -> bool {
    p.ancestors()
        .any(|a| a.file_name().is_some_and(|s| s.as_bytes().starts_with(b".vault24-")))
}
fn scoped<T>(p: &Path, f: impl FnOnce(&mut Scope) -> R<T>) -> R<T> {
    let mut mounts = MOUNTS.lock().map_err(|_| bad())?;
    for root in p.ancestors() {
        if let Some(s) = mounts.get_mut(root) {
            return f(s);
        }
    }
    Err(bad())
}
pub fn relocate(src: &Path, dst: &Path) -> R<()> {
    if !protected(src) {
        return std::fs::rename(src, dst);
    }
    scoped(src, |s| {
        let g = s.files.get(src).ok_or_else(bad)?.clone();
        std::fs::rename(src, dst)?;
        s.files.remove(src);
        s.files.insert(dst.into(), g);
        Ok(())
    })
}
pub struct PageFile {
    pub raw: File,
    g: Option<Arc<Generation>>,
    cursor: Mutex<u64>,
}
impl PageFile {
    fn wrap(raw: File, g: Option<Arc<Generation>>) -> Self {
        Self {
            raw,
            g,
            cursor: Mutex::new(0),
        }
    }
    pub fn create(p: &Path, dst: &Path) -> R<Self> {
        if protected(p) && p.try_exists()? {
            std::fs::remove_file(p)?;
        }
        let f = OpenOptions::new()
            .mode(0o600)
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(p)?;
        Self::writing(f, dst, true)
    }
    pub fn scratch(f: File, p: &Path) -> R<Self> {
        Self::writing(f, p, false)
    }
    fn writing(raw: File, p: &Path, register: bool) -> R<Self> {
        if !protected(p) {
            return Ok(Self::wrap(raw, None));
        }
        scoped(p, |s| {
            let salt: Salt = random()?;
            let mut info = b"dost/sdk24/file/".to_vec();
            info.extend_from_slice(p.as_os_str().as_bytes());
            info.extend_from_slice(&salt);
            let domain = hash(&info);
            let g = Arc::new(Generation {
                secret: s.key,
                salt,
                aead: cipher(&s.key, &salt, &domain)?,
                domain,
                state: Mutex::new((0, Vec::new())),
            });
            if register {
                s.registrations += 1;
                if s.registrations % 256 == 0 {
                    s.files
                        .retain(|path, g| Arc::strong_count(g) > 1 || path.try_exists().unwrap_or(true));
                }
                s.files.insert(p.into(), g.clone());
            }
            Ok(Self::wrap(raw, Some(g)))
        })
    }
    pub fn open(p: impl AsRef<Path>) -> R<Self> {
        let p = p.as_ref();
        let raw = File::open(p)?;
        if !protected(p) {
            return Ok(Self::wrap(raw, None));
        }
        let g = scoped(p, |s| s.files.get(p).cloned().ok_or_else(bad))?;
        let size = g.state.lock().unwrap().0;
        if raw.metadata()?.len() != size.div_ceil(PAGE) * FRAME {
            return Err(bad());
        }
        Ok(Self::wrap(raw, Some(g)))
    }
    pub fn len(&self) -> R<u64> {
        match &self.g {
            None => Ok(self.raw.metadata()?.len()),
            Some(g) => Ok(g.state.lock().unwrap().0),
        }
    }
    pub fn sync_all(&self) -> R<()> {
        self.raw.sync_all()
    }
    fn aad(g: &Generation, i: u64) -> [u8; 40] {
        let mut a = [0; 40];
        a[..32].copy_from_slice(&g.domain);
        a[32..].copy_from_slice(&i.to_be_bytes());
        a
    }
    fn load(&self, g: &Generation, i: u64, frame: &mut [u8; FRAME as usize]) -> R<()> {
        self.raw.read_exact_at(frame, i * FRAME)?;
        let (iv, b) = frame.split_at_mut(12);
        g.aead
            .open_in_place(
                Nonce::try_assume_unique_for_key(iv).map_err(|_| bad())?,
                Aad::from(Self::aad(g, i)),
                b,
            )
            .map_err(|_| bad())?;
        Ok(())
    }
    pub fn read_exact_at(&self, mut buf: &mut [u8], mut at: u64) -> R<()> {
        let Some(g) = &self.g else {
            return self.raw.read_exact_at(buf, at);
        };
        if at
            .checked_add(buf.len() as u64)
            .is_none_or(|n| n > self.len().unwrap_or(0))
        {
            return Err(bad());
        }
        let mut frame = [0; FRAME as usize];
        while !buf.is_empty() {
            let i = at / PAGE;
            let pos = (at % PAGE) as usize;
            let n = buf.len().min(PAGE as usize - pos);
            self.load(g, i, &mut frame)?;
            buf[..n].copy_from_slice(&frame[12 + pos..12 + pos + n]);
            buf = &mut buf[n..];
            at += n as u64;
        }
        Ok(())
    }
    pub fn read_at(&self, b: &mut [u8], at: u64) -> R<usize> {
        let n = self.len()?.saturating_sub(at).min(b.len() as u64) as usize;
        if n > 0 {
            self.read_exact_at(&mut b[..n], at)?
        }
        Ok(n)
    }
    pub fn write_all_at(&self, mut data: &[u8], mut at: u64) -> R<()> {
        let Some(g) = &self.g else {
            return self.raw.write_all_at(data, at);
        };
        let mut state = g.state.lock().map_err(|_| bad())?;
        while !data.is_empty() {
            let i = at / PAGE;
            let pos = (at % PAGE) as usize;
            let n = data.len().min(PAGE as usize - pos);
            let mut frame = [0; FRAME as usize];
            if state.1.get(i as usize) == Some(&true) && n < PAGE as usize {
                self.load(g, i, &mut frame)?
            }
            let iv = random::<12>()?;
            frame[..12].copy_from_slice(&iv);
            frame[12 + pos..12 + pos + n].copy_from_slice(&data[..n]);
            let tag = g
                .aead
                .seal_in_place_separate_tag(
                    Nonce::assume_unique_for_key(iv),
                    Aad::from(Self::aad(g, i)),
                    &mut frame[12..12 + PAGE as usize],
                )
                .map_err(|_| bad())?;
            frame[12 + PAGE as usize..].copy_from_slice(tag.as_ref());
            self.raw.write_all_at(&frame, i * FRAME)?;
            if i as usize >= state.1.len() {
                state.1.resize(i as usize + 1, false)
            }
            state.1[i as usize] = true;
            at += n as u64;
            state.0 = state.0.max(at);
            data = &data[n..];
        }
        Ok(())
    }
}
impl Write for &PageFile {
    fn write(&mut self, b: &[u8]) -> R<usize> {
        let mut at = self.cursor.lock().unwrap();
        self.write_all_at(b, *at)?;
        *at += b.len() as u64;
        Ok(b.len())
    }
    fn flush(&mut self) -> R<()> {
        Ok(())
    }
}
impl Write for PageFile {
    fn write(&mut self, b: &[u8]) -> R<usize> {
        (&*self).write(b)
    }
    fn flush(&mut self) -> R<()> {
        Ok(())
    }
}
impl Read for &PageFile {
    fn read(&mut self, b: &mut [u8]) -> R<usize> {
        let mut at = self.cursor.lock().unwrap();
        let n = self.read_at(b, *at)?;
        *at += n as u64;
        Ok(n)
    }
}
impl Seek for &PageFile {
    fn seek(&mut self, s: SeekFrom) -> R<u64> {
        let mut at = self.cursor.lock().unwrap();
        *at = match s {
            SeekFrom::Start(n) => n,
            SeekFrom::Current(n) => at.checked_add_signed(n).ok_or_else(bad)?,
            SeekFrom::End(n) => self.len()?.checked_add_signed(n).ok_or_else(bad)?,
        };
        Ok(*at)
    }
}
impl ExtentReader for PageFile {
    fn byte_len(&self) -> R<u64> {
        self.len()
    }
    fn read_exact_at(&self, b: &mut [u8], a: u64) -> R<()> {
        self.read_exact_at(b, a)
    }
}
pub fn input(p: impl AsRef<Path>) -> R<Input> {
    let p = p.as_ref();
    if protected(p) {
        Ok(Input::Virtual(Arc::new(PageFile::open(p)?)))
    } else {
        Ok(Input::Native(File::open(p)?))
    }
}
pub fn read_disk(p: impl AsRef<Path>) -> R<Vec<u8>> {
    let mut b = vec![];
    PageFile::open(p)?.read_to_end(&mut b)?;
    Ok(b)
}
impl Read for PageFile {
    fn read(&mut self, b: &mut [u8]) -> R<usize> {
        (&*self).read(b)
    }
}
impl Seek for PageFile {
    fn seek(&mut self, s: SeekFrom) -> R<u64> {
        (&*self).seek(s)
    }
}
#[cfg(test)]
impl PageFile {
    pub fn set_len(&self, n: u64) -> R<()> {
        assert!(self.g.is_none());
        self.raw.set_len(n)
    }
}
#[test]
fn encrypted_page_roundtrip_and_rejection() -> R<()> {
    let d = std::env::temp_dir().join(format!(".vault24-{:x}", u(&random::<8>()?)));
    std::fs::create_dir(&d)?;
    let _guard = mount(&d, &[99; 32])?;
    let p = d.join("run");
    let f = PageFile::create(&p, &p)?;
    let mut body = vec![b'x'; 8192];
    f.write_all_at(&body, 0)?;
    f.write_all_at(b"xyz", 4067)?;
    body[4067..4070].copy_from_slice(b"xyz");
    assert_eq!(read_disk(&p)?, body);
    let raw = std::fs::read(&p)?;
    assert_eq!(raw.len(), 3 * 4096);
    assert!(!raw.windows(32).any(|w| w == [b'x'; 32]));
    let q = d.join("manifest");
    let other = PageFile::create(&q, &q)?;
    other.write_all_at(&body, 0)?;
    other.raw.write_all_at(&raw, 0)?;
    assert!(read_disk(&q).is_err());
    f.raw.write_all_at(&raw[..FRAME as usize], FRAME)?;
    assert!(read_disk(&p).is_err());
    f.raw.set_len(30)?;
    assert!(read_disk(&p).is_err());
    dostoevsky_core::goos::remove_all(&d)
}

// The caller encrypts this inventory. Each immutable file has its own original
// key domain even after a restore into a fresh session.
pub(crate) fn freeze26(dir: &Path, dest: &Path) -> R<Vec<u8>> {
    let (files, key) = scoped(dir, |s| Ok((s.files.clone(), s.key)))?;
    let mut b = key.to_vec();
    for (p, g) in files {
        if !p.try_exists()? {
            continue;
        }
        let name = p.strip_prefix(dir).map_err(|_| bad())?.to_str().ok_or_else(bad)?;
        let n = u16::try_from(name.len()).map_err(|_| bad())?;
        let size = g.state.lock().map_err(|_| bad())?.0;
        let file = File::open(&p)?;
        if file.metadata()?.len() != size.div_ceil(PAGE) * FRAME {
            return Err(bad());
        }
        file.sync_all()?;
        std::fs::hard_link(&p, dest.join(b.len().to_string()))?;
        b.extend(n.to_be_bytes());
        b.extend(name.as_bytes());
        b.extend(size.to_be_bytes());
        b.extend(g.secret);
        b.extend(g.salt);
        b.extend(g.domain);
    }
    File::open(dest)?.sync_all()?;
    Ok(b)
}
pub(crate) fn thaw26(dir: &Path, src: &Path, b: &[u8]) -> R<()> {
    let mut i = 32;
    let mut files = BTreeMap::new();
    while i < b.len() {
        let f = src.join(i.to_string());
        let n = u16::from_be_bytes(b.get(i..i + 2).ok_or_else(bad)?.try_into().unwrap()) as usize;
        i += 2;
        let name = Path::new(std::str::from_utf8(b.get(i..i + n).ok_or_else(bad)?).map_err(|_| bad())?);
        if !name.starts_with(".dostoevsky-memory/segments-v1")
            || !name.components().all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(bad());
        }
        i += n;
        let r = b.get(i..i + 88).ok_or_else(bad)?;
        i += 88;
        let size = u(r);
        let secret: Key = r[8..40].try_into().unwrap();
        let salt: Salt = r[40..56].try_into().unwrap();
        let domain: Key = r[56..].try_into().unwrap();
        let meta = std::fs::symlink_metadata(&f)?;
        if !meta.is_file() || Some(meta.len()) != size.div_ceil(PAGE).checked_mul(FRAME) {
            return Err(bad());
        }
        let p = dir.join(name);
        dostoevsky_core::goos::mkdir_all(p.parent().ok_or_else(bad)?)?;
        std::fs::hard_link(f, &p)?;
        files.insert(
            p,
            Arc::new(Generation {
                secret,
                salt,
                domain,
                aead: cipher(&secret, &salt, &domain)?,
                state: Mutex::new((size, vec![])),
            }),
        );
    }
    scoped(dir, |s| {
        s.key = b.get(..32).ok_or_else(bad)?.try_into().unwrap();
        s.files = files;
        Ok(())
    })
}
pub(crate) fn sdk_identity26(root: &Path) -> R<Vec<u8>> {
    scoped(root, |s| Ok(hash(&s.key)[..16].to_vec()))
}

pub(crate) fn install26(src: &Path, dst: &Path) -> R<()> {
    scoped(src, |s| {
        let g = s.files.get(src).cloned().ok_or_else(bad)?;
        std::fs::hard_link(src, dst)?;
        s.files.insert(dst.into(), g);
        std::fs::remove_file(src)?;
        s.files.remove(src);
        Ok(())
    })
}
