//! The WAL lock is the last resource released after the projector and scratch.
//! Explicit unlock also releases the open-file-description lock when another
//! descriptor was duplicated (for instance during process creation).
use super::*;
pub(super) struct WalGuard(pub File, u32);
impl WalGuard {
    pub(super) fn acquire(file: File) -> R<Self> {
        file.try_lock().map_err(err)?;
        Ok(Self(file, std::process::id()))
    }
}
impl std::ops::Deref for WalGuard {
    type Target = File;
    fn deref(&self) -> &File {
        &self.0
    }
}
impl Drop for WalGuard {
    fn drop(&mut self) {
        if self.1 == std::process::id() {
            let _ = self.0.unlock();
        }
    }
}

// A fresh random salt and compartment-specific authenticator identify owned
// disposable directories even if killed between mkdir and the first page write.
// Never sweep legacy unlabelled scratch or another compartment's generations.
const PREFIX: &str = ".vault24-sdk25-";
fn label(key: &Key, salt: &Salt) -> R<String> {
    let tag = derive(key, salt, b"dost/sdk25/owned-projection-directory")?;
    Ok(format!(
        "{PREFIX}{}{}",
        dostoevsky_format::sha256::hex(salt),
        dostoevsky_format::sha256::hex(&tag)
    ))
}
/// Removes this compartment's scratch directories left by an earlier process.
pub(super) fn sweep(root: &Path, key: &Key, existing: bool) -> R<()> {
    if existing {
        for item in dostoevsky_core::goos::read_dir(root).map_err(std::io::Error::from)? {
            let name = item.name.clone();
            let Some(name) = name.to_str() else { continue };
            let Some(rest) = name.strip_prefix(PREFIX) else {
                continue;
            };
            if rest.len() != 96 || !rest.bytes().all(|c| c.is_ascii_hexdigit()) {
                continue;
            }
            let mut salt = [0; 16];
            for (i, b) in salt.iter_mut().enumerate() {
                *b = u8::from_str_radix(&rest[2 * i..2 * i + 2], 16).map_err(err)?;
            }
            let path = root.join(&item.name);
            if label(key, &salt)? == name && fs::symlink_metadata(&path)?.file_type().is_dir() {
                dostoevsky_core::goos::remove_all(&path)?;
            }
        }
    }
    Ok(())
}
/// A fresh scratch directory name for this compartment. It draws random bytes, which the first time in a process
/// can take tens of milliseconds.
pub(super) fn name(root: &Path, key: &Key) -> R<PathBuf> {
    let start = Instant::now();
    let salt = random()?;
    let elapsed = start.elapsed();
    if std::env::var_os("DOST_PROFILE").is_some() {
        eprintln!("scratch_random_us={}", elapsed.as_micros());
    }
    Ok(root.canonicalize()?.join(label(key, &salt)?))
}
/// The handle's scratch directory, made on the first call.
pub(super) fn scratch<'a>(cell: &'a std::sync::OnceLock<Temp>, root: &Path, key: &Key) -> R<&'a Path> {
    if let Some(dir) = cell.get() {
        return Ok(&dir.0);
    }
    let dir = name(root, key)?;
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(&cell.get_or_init(|| Temp(dir)).0)
}
impl Compartment {
    pub(super) fn scratch(&self) -> R<&Path> {
        scratch(&self.scratch, &self.base, &self.key)
    }
}
#[test]
fn duplicate_descriptor_does_not_extend_vault_ownership() -> R<()> {
    let path = std::env::temp_dir().join(format!("lock25-{:x}", u(&random::<8>()?)));
    let v = Vault::open(&path)?;
    let _clean = Temp(path);
    let key = [4; 32];
    let mut c = v.compartment("one", &key)?;
    let extra = c.file.try_clone()?;
    assert!(v.compartment("one", &key).is_err());
    c.put_many(b"lab/doc/k\t1\treopen\n")?;
    drop(c);
    let c = v.compartment("one", &key)?;
    assert_eq!(c.search("reopen", 1)?, ["lab/doc/k"]);
    drop(extra);
    assert!(v.compartment("one", &key).is_err());
    Ok(())
}
#[test]
fn reclaim_only_authenticated_orphans() -> R<()> {
    let path = std::env::temp_dir().join(format!("owner25-{:x}", u(&random::<8>()?)));
    let v = Vault::open(&path)?;
    let _clean = Temp(path.clone());
    let a = v.compartment("a", &[1; 32])?;
    let b = v.compartment("b", &[1; 32])?;
    let stale = path.join(label(&a.key, &[5; 16])?);
    fs::create_dir(&stale)?;
    let legacy = path.join(".vault24-legacy");
    fs::create_dir(&legacy)?;
    let fake = path.join(format!("{PREFIX}{}", "0".repeat(96)));
    fs::create_dir(&fake)?;
    let link = path.join(label(&a.key, &[6; 16])?);
    std::os::unix::fs::symlink(&legacy, &link)?;
    drop(a);
    assert!(v.compartment("a", &[0; 32]).is_err());
    assert!(stale.exists());
    let _new = v.compartment("a", &[1; 32])?;
    assert!(!stale.exists() && b.scratch()?.exists() && legacy.exists() && fake.exists() && link.is_symlink());
    Ok(())
}
#[test]
fn ranked_only_makes_scratch_when_first_needed() -> R<()> {
    let path = std::env::temp_dir().join(format!("lazy25-{:x}", u(&random::<8>()?)));
    let v = Vault::open(&path)?;
    let _clean = Temp(path.clone());
    let made = || -> R<usize> {
        Ok(dostoevsky_core::goos::read_dir(&path)
            .map_err(std::io::Error::from)?
            .into_iter()
            .filter(|e| e.name.to_str().is_some_and(|n| n.starts_with(PREFIX)))
            .count())
    };
    let query = r#"{"op":"rank","query":"tea"}"#;
    let mut c = v.ranked_only("a", &[1; 32], true)?;
    c.put_many(b"lab/doc/k\t1\tginger tea\n")?;
    assert_eq!(made()?, 0, "open and writes need none");
    c.d0(query)?;
    assert_eq!(made()?, 1, "building a view does");
    c.flush_ranked("unicode1")?;
    drop(c);
    assert_eq!(made()?, 0, "removed with the handle");
    let mut c = v.ranked_only("a", &[1; 32], false)?;
    c.d0(query)?;
    assert_eq!((c.rank_status(), made()?), ("loaded", 0), "a saved view needs none");
    Ok(())
}
