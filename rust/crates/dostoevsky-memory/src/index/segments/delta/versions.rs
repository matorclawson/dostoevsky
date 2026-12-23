//! Immutable metadata edits. Only DELTA names a durable prefix. Each
//! namespace has its own rebase budget but neither can commit separately.
use super::*;
const CAP: usize = 8 << 20;
const MAX_CHAIN: usize = 256;
pub(super) type Name = fn(&Path, u64) -> PathBuf;
struct Image {
    bytes: Vec<u8>,
    ids: Vec<u64>,
    base: usize,
    debt: usize,
}
fn read(root: &Path, name: Name, mut serial: u64) -> Result<Image> {
    let mut chain = vec![];
    let mut size = 0;
    while serial != 0 {
        let p = name(root, serial);
        let len = logical(&PageFile::open(&p).map_err(from_io)?).map_err(from_io)?;
        if len > CAP as u64 + 32 || chain.len() >= MAX_CHAIN {
            return Err(bad());
        }
        size += len as usize;
        if size > 2 * (CAP + 32) {
            return Err(bad());
        }
        let b = pages::read_disk(&p).map_err(from_io)?;
        let mut c = Cursor::new(disk::check(&b)?);
        let parent = c.u64().ok_or_else(bad)?;
        if parent >= serial {
            return Err(bad());
        }
        chain.push((serial, b));
        serial = parent;
    }
    let base = chain.last().ok_or_else(bad)?.1.len();
    if size > base * 2 {
        return Err(bad());
    }
    let mut bytes = Vec::new();
    let mut ids = vec![];
    for (id, b) in chain.into_iter().rev() {
        ids.push(id);
        let mut c = Cursor::new(&b[8..b.len() - 4]);
        let n = c.u32().ok_or_else(bad)? as usize;
        if n > CAP {
            return Err(bad());
        }
        if ids.len() == 1 {
            bytes.extend_from_slice(c.take(n).ok_or_else(bad)?);
            if !c.finished() {
                return Err(bad());
            }
        } else {
            bytes.resize(n, 0);
            let mut end = 0;
            while !c.finished() {
                let lo = c.u32().ok_or_else(bad)? as usize;
                let len = c.u32().ok_or_else(bad)? as usize;
                if lo < end || lo > n || len == 0 || len > n - lo {
                    return Err(bad());
                }
                end = lo + len;
                bytes[lo..end].copy_from_slice(c.take(len).ok_or_else(bad)?);
            }
        }
    }
    Ok(Image {
        bytes,
        ids,
        base,
        debt: size - base,
    })
}
pub(super) fn load(root: &Path, name: Name, id: u64) -> Result<Vec<u8>> {
    Ok(read(root, name, id)?.bytes)
}
pub(super) fn publish(root: &Path, name: Name, id: u64, prev: u64, new: &[u8]) -> Result<Vec<u64>> {
    if id <= prev || new.len() > CAP {
        return Err(limit());
    }
    let mut b = vec![];
    let mut retire = vec![];
    if prev != 0 {
        let old = read(root, name, prev)?;
        let room = old.base - old.debt;
        write_u64(&mut b, prev);
        write_u32(&mut b, new.len() as u32);
        let mut i = 0;
        while i < new.len() && b.len() + 4 <= room {
            if old.bytes.get(i) == Some(&new[i]) {
                i += 1;
                continue;
            }
            let start = i;
            while i < new.len() && old.bytes.get(i) != Some(&new[i]) {
                i += 1
            }
            write_u32(&mut b, start as u32);
            write_u32(&mut b, (i - start) as u32);
            b.extend_from_slice(&new[start..i]);
        }
        if b.len() + 4 > room || old.ids.len() >= MAX_CHAIN || b.len() > new.len() + 12 {
            b.clear();
            retire = old.ids;
        }
    }
    #[cfg(test)]
    if std::env::var("DELTA_CHILD_CRASH").as_deref() == Ok("rebase") {
        b.clear();
    }
    if b.is_empty() {
        write_u64(&mut b, 0);
        write_u32(&mut b, new.len() as u32);
        b.extend_from_slice(new);
    }
    disk::finish(&mut b);
    disk::publish(root, &name(root, id), |w| {
        let n = b.len() / 2;
        w.write_all(&b[..n])?;
        #[cfg(test)]
        if b[..8] == [0; 8] && std::env::var_os("DELTA_CHILD_DIR").is_some() {
            w.flush()?;
            store::crash_point("rebase");
        }
        w.write_all(&b[n..])
    })?;
    Ok(retire)
}
#[test]
fn version_edit_chain_rebase_and_corruption() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    let root = temp_store_dir("version18");
    dostoevsky_core::goos::mkdir_all(&root).map_err(from_io)?;
    let mut bytes = vec![1; 131072];
    let name = forward::meta;
    publish(&root, name, 1, 0, &bytes)?;
    bytes[123] = 2;
    assert!(publish(&root, name, 2, 1, &bytes)?.is_empty());
    assert_eq!(load(&root, name, 2)?, bytes);
    assert!(fs::metadata(name(&root, 2)).unwrap().len() < 40);
    bytes.fill(5);
    assert_eq!(publish(&root, name, 3, 2, &bytes)?, vec![1, 2]);
    fs::write(name(&root, 1), b"torn").unwrap();
    assert!(load(&root, name, 2).is_err());
    assert_eq!(load(&root, name, 3)?, bytes);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
