//! Isolated v42 storage experiment. Never opens a production store.
#![forbid(unsafe_code)]
// The lab binary is carried from v42.28 as delivered.
#![allow(clippy::manual_is_multiple_of, clippy::too_many_arguments)]
#[cfg(all(feature = "lab-jemalloc", not(feature = "lab-heap")))]
#[global_allocator]
static ALLOC15: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
#[cfg(feature = "lab-heap")]
#[global_allocator]
static HEAP: dostoevsky_memory::heap4213::Track = dostoevsky_memory::heap4213::Track;
include!("../crypto18.inc");
fn scratch() -> R<File> {
    let path = std::env::temp_dir().join(format!("d42-{:x}", u(&random::<8>()?)));
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    std::fs::remove_file(path)?;
    Ok(f)
}
// Each run has a trusted directory digest. One private guide per scope.
const PAGE: usize = 4096;
const TOTAL: usize = 16384;
fn build(f: &mut File, keys: &[Key]) -> R<Key> {
    let id = random::<16>()?;
    let mut dir = id.to_vec();
    let mut cursor = 16 + 64 * keys.len();
    for (c, k) in keys.iter().enumerate() {
        let start = TOTAL * c / keys.len();
        let count = TOTAL * (c + 1) / keys.len() - start;
        let tag = derive(k, &id, b"route")?;
        let mut entry = tag[..16].to_vec();
        entry.extend((cursor as u64).to_be_bytes());
        let mut guide = (count as u64).to_be_bytes().to_vec();
        guide.extend(derive(k, &id, b"fence")?[..16].iter());
        let private = seal(&cipher(k, &id, b"guide")?, 0, &entry, guide)?;
        dir.extend(&entry);
        dir.extend(private);
        let ctx = cipher(k, &id, b"page")?;
        for i in 0..count {
            let mut b = vec![0; PAGE];
            b[..8].copy_from_slice(&(i as u64).to_be_bytes());
            let frame = seal(&ctx, i as u64, &tag, b)?;
            f.write_all_at(&frame, cursor as u64)?;
            cursor += frame.len()
        }
    }
    f.write_all_at(&dir, 0)?;
    f.sync_all()?;
    Ok(hash(&dir))
}
struct Reader {
    start: u64,
    count: u64,
    ctx: LessSafeKey,
    tag: Key,
}
fn mount(f: &File, keys: &[Key], pin: Key) -> R<Vec<Reader>> {
    let dir = read(f, 0, 16 + 64 * keys.len())?;
    if hash(&dir) != pin {
        return Err(bad());
    }
    let id = dir[..16].try_into().unwrap();
    let mut route = BTreeMap::new();
    for e in dir[16..].chunks_exact(64) {
        if route.insert(&e[..16], e).is_some() {
            return Err(bad());
        }
    }
    let mut cursor = dir.len() as u64;
    let mut out = vec![];
    for k in keys {
        let tag = derive(k, &id, b"route")?;
        let e = route.get(&tag[..16]).ok_or_else(bad)?;
        let guide = open(&cipher(k, &id, b"guide")?, 0, &e[..24], e[24..].to_vec())?;
        let count = u(&guide);
        let start = u(&e[16..]);
        if start != cursor || count == 0 || count > TOTAL as u64 || guide[8..] != derive(k, &id, b"fence")?[..16] {
            return Err(bad());
        }
        cursor += count * (PAGE + 16) as u64;
        out.push(Reader {
            start,
            count,
            ctx: cipher(k, &id, b"page")?,
            tag,
        });
    }
    if cursor != f.metadata()?.len() {
        return Err(bad());
    }
    Ok(out)
}
impl Reader {
    fn fetch(&self, f: &File, i: u64) -> R<()> {
        if i >= self.count {
            return Err(bad());
        }
        let b = open(
            &self.ctx,
            i,
            &self.tag,
            read(f, self.start + i * (PAGE + 16) as u64, PAGE + 16)?,
        )?;
        if u(&b) != i || b[8..].iter().any(|&x| x != 0) {
            return Err(bad());
        }
        Ok(())
    }
}
// Test-only single-writer journal. Caller supplies the independently retained receipt.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cut {
    seq: u64,
    end: u64,
    chain: Key,
    pin: Key,
}
const EMPTY: Cut = Cut {
    seq: 0,
    end: 8192,
    chain: [0; 32],
    pin: [0; 32],
};
#[derive(Default)]
struct Projection {
    seen: BTreeMap<(u64, u64), (Key, u64)>,
    next: BTreeMap<u64, u64>,
}
impl Projection {
    fn admit(&mut self, scope: u64, group: u64, body: &[u8]) -> R<(u64, bool)> {
        let h = hash(body);
        if let Some(&(prev, i)) = self.seen.get(&(scope, group)) {
            return if h == prev { Ok((i, false)) } else { Err(bad()) };
        }
        let next = self.next.entry(scope).or_default();
        let i = *next;
        *next = i.checked_add(1).ok_or_else(bad)?;
        self.seen.insert((scope, group), (h, i));
        Ok((i, true))
    }
}
fn append(
    f: &File,
    key: &Key,
    cut: Cut,
    p: &mut Projection,
    scope: u64,
    group: u64,
    tier: u8,
    body: &[u8],
    stop: bool,
) -> R<Cut> {
    if body.len() > 65536 {
        return Err(bad());
    }
    let seq = cut.seq.checked_add(1).ok_or_else(bad)?;
    let mut tx = Projection::default();
    if let Some(t) = p.seen.get(&(scope, group)) {
        tx.seen.insert((scope, group), *t);
    }
    tx.next.insert(scope, *p.next.get(&scope).unwrap_or(&0));
    let (i, new) = tx.admit(scope, group, &[&[tier][..], body].concat())?;
    if !new {
        return Ok(cut);
    }
    let salt = random::<16>()?;
    let mut row = group.to_be_bytes().to_vec();
    row.extend(i.to_be_bytes());
    row.push(tier);
    let compressed = lz4_flex::block::compress_prepend_size(body);
    row.extend((compressed.len() as u64).to_be_bytes());
    row.extend(compressed);
    row.resize(pad(row.len())?, 0);
    let mut header = salt.to_vec();
    header.extend(scope.to_be_bytes());
    header.extend(((row.len() + 16) as u64).to_be_bytes());
    let mut aad = header.clone();
    aad.extend(cut.chain);
    let sk = derive(key, &scope_salt(scope), b"scope")?;
    let sealed = seal(&cipher(&sk, &salt, b"epoch")?, 0, &aad, row)?;
    header.extend(sealed);
    f.write_all_at(&header, cut.end)?;
    f.sync_data()?;
    if stop {
        return Err(bad());
    }
    let end = cut.end + header.len() as u64;
    let mut ring = random::<16>()?.to_vec();
    ring.extend(seq.to_be_bytes());
    let mut meta = end.to_be_bytes().to_vec();
    let chain = hash(&[cut.chain.as_slice(), &header].concat());
    meta.extend(chain);
    let ct = seal(
        &cipher(key, &ring[..16].try_into().unwrap(), b"visible")?,
        0,
        &ring,
        meta,
    )?;
    ring.extend(ct);
    ring.resize(4096, 0);
    f.write_all_at(&ring, (seq % 2) * 4096)?;
    f.sync_data()?;
    p.next.extend(tx.next);
    p.seen.extend(tx.seen);
    Ok(Cut {
        seq,
        end,
        chain,
        pin: hash(&ring),
    })
}
fn scope_salt(scope: u64) -> Salt {
    (scope as u128).to_be_bytes()
}
fn recover(f: &File, k: &Key, c: Cut) -> R<Projection> {
    let mut p = Projection::default();
    if c == EMPTY {
        return Ok(p);
    }
    let slot = read(f, c.seq % 2 * 4096, 4096)?;
    if hash(&slot) != c.pin || u(&slot[16..]) != c.seq {
        return Err(bad());
    }
    let meta = open(
        &cipher(k, &slot[..16].try_into().unwrap(), b"visible")?,
        0,
        &slot[..24],
        slot[24..80].to_vec(),
    )?;
    if u(&meta) != c.end || meta[8..] != c.chain || f.metadata()?.len() < c.end {
        return Err(bad());
    }
    let mut pos = 8192;
    let mut chain = [0; 32];
    for _ in 0..c.seq {
        let head = read(f, pos, 32)?;
        let s = u(&head[16..]);
        let len = u(&head[24..]);
        if !(41..=131072).contains(&len) || pos + 32 + len > c.end {
            return Err(bad());
        }
        let raw = read(f, pos + 32, len as usize)?;
        let sk = derive(k, &scope_salt(s), b"scope")?;
        let aad = [head.as_slice(), &chain].concat();
        chain = hash(&[chain.as_slice(), &head, &raw].concat());
        let b = open(&cipher(&sk, &head[..16].try_into().unwrap(), b"epoch")?, 0, &aad, raw)?;
        let n = u(&b[17..]) as usize;
        if n < 4 || n > b.len() - 25 || u32::from_le_bytes(b[25..29].try_into().unwrap()) > 65536 {
            return Err(bad());
        }
        let body = lz4_flex::block::decompress_size_prepended(&b[25..25 + n]).map_err(|_| bad())?;
        if p.admit(s, u(&b), &[&b[16..17], &body].concat())? != (u(&b[8..]), true) {
            return Err(bad());
        }
        pos += 32 + len;
    }
    if chain != c.chain || pos != c.end {
        return Err(bad());
    }
    Ok(p)
}
#[path = "v42lab/grouped.rs"]
mod grouped;
#[path = "v42lab/recovery.rs"]
mod recovery;
fn main() -> R<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        dostoevsky_memory::provenance::print(env!("CARGO_BIN_NAME"));
        return Ok(());
    }
    #[cfg(all(feature = "native-live", feature = "codec-probe"))]
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some(
            "profile4212"
                | "profile4213"
                | "profile4214"
                | "profile4215"
                | "profile4216"
                | "profile4217"
                | "profile4218"
                | "profile4219"
        )
    ) {
        dostoevsky_memory::provenance::print(env!("CARGO_BIN_NAME"));
        return recovery::integrated::run4211();
    }
    if std::env::args().nth(1).as_deref() == Some("profile4211") {
        return recovery::integrated::run4211();
    }
    if std::env::args().nth(1).as_deref() == Some("profile429")
        || std::env::args().nth(1).as_deref() == Some("profile4210")
    {
        return recovery::integrated::run429();
    }
    #[cfg(all(feature = "native-live", feature = "codec-probe"))]
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some("profile426" | "profile427" | "profile428")
    ) {
        return recovery::profile426();
    }
    #[cfg(feature = "native-live")]
    if std::env::args().nth(1).as_deref() == Some("stream425") {
        return recovery::stream425();
    }
    if std::env::args().nth(1).as_deref() == Some("reconcile-demo") {
        return recovery::reconciliation_demo();
    }
    #[cfg(feature = "native-live")]
    if std::env::args().nth(1).as_deref() == Some("indexed") {
        return recovery::bench();
    }
    if std::env::args().nth(1).as_deref() == Some("recovery-wave") {
        return recovery::wave();
    }
    if std::env::args().nth(1).as_deref() == Some("recover-lab") {
        return recovery::run();
    }
    if std::env::args().nth(1).as_deref() == Some("lazy") {
        return grouped::lazy();
    }
    if std::env::args().nth(1).as_deref() == Some("grouped") {
        return grouped::run();
    }
    let c: usize = std::env::args().nth(1).ok_or_else(bad)?.parse().map_err(|_| bad())?;
    if ![1, 5, 16, 50, 128].contains(&c) {
        return Err(bad());
    }
    let mut f = scratch()?;
    let keys = (0..c).map(|_| random()).collect::<R<Vec<Key>>>()?;
    let t = Instant::now();
    let pin = build(&mut f, &keys)?;
    let seal = t.elapsed().as_nanos();
    let t = Instant::now();
    let r = mount(&f, &keys, pin)?;
    let mount_ns = t.elapsed().as_nanos();
    let t = Instant::now();
    for a in &r {
        for i in 0..a.count {
            a.fetch(&f, i)?
        }
    }
    let scan = t.elapsed().as_nanos();
    let mut seed = 42u64;
    let mut slots = vec![];
    for _ in 0..50 {
        let t = Instant::now();
        for _ in 0..100 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let a = &r[(seed >> 32) as usize % c];
            a.fetch(&f, (seed >> 16) % a.count)?;
        }
        slots.push(t.elapsed().as_nanos())
    }
    let journal = scratch()?;
    let mut cut = EMPTY;
    let mut p = Projection::default();
    let master = random()?;
    let t = Instant::now();
    for j in 0..128 {
        cut = append(
            &journal,
            &master,
            cut,
            &mut p,
            j % c as u64,
            j,
            (j % 2) as u8,
            &[4; 200],
            false,
        )?;
    }
    let commit = t.elapsed().as_nanos();
    let t = Instant::now();
    let restored = recover(&journal, &master, cut)?;
    if restored.seen != p.seen {
        return Err(bad());
    }
    println!(
        "{seal} {mount_ns} {scan} {commit} {} {} {}",
        t.elapsed().as_nanos(),
        cut.end,
        f.metadata()?.len()
    );
    let status = std::fs::read_to_string("/proc/self/status")?;
    println!(
        "{}",
        status
            .lines()
            .find(|l| l.starts_with("VmHWM:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .ok_or_else(bad)?
    );
    for x in slots {
        println!("{x}")
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pad_examples() {
        assert_eq!(pad(200).unwrap(), 208);
        assert_eq!(pad(1500).unwrap(), 1536);
        assert!(pad(usize::MAX).is_err());
    }
    #[test]
    fn replay() -> R<()> {
        let f = scratch()?;
        let k = random()?;
        let mut p = Projection::default();
        let a = append(&f, &k, EMPTY, &mut p, 1, 1, 0, b"original", false)?;
        assert_eq!(append(&f, &k, a, &mut p, 1, 1, 0, b"original", false)?, a);
        assert!(append(&f, &k, a, &mut p, 1, 1, 1, b"original", false).is_err());
        assert!(append(&f, &k, a, &mut p, 2, 1, 1, b"pending", true).is_err());
        let salt = read(&f, a.end, 16)?;
        f.set_len(a.end + 22)?;
        let mut reopened = recover(&f, &k, a)?;
        let b = append(&f, &k, a, &mut reopened, 2, 1, 1, b"new", false)?;
        assert_ne!(salt, read(&f, a.end, 16)?);
        assert_eq!(recover(&f, &k, b)?.next, BTreeMap::from([(1, 1), (2, 1)]));
        assert!(recover(&f, &[0; 32], b).is_err());
        f.write_all_at(&[1], 100)?;
        assert!(recover(&f, &k, b).is_err());
        Ok(())
    }
    #[test]
    fn changed_frame() -> R<()> {
        let f = scratch()?;
        let k = random()?;
        let mut p = Projection::default();
        let a = append(&f, &k, EMPTY, &mut p, 1, 1, 0, b"x", false)?;
        f.write_all_at(&[read(&f, 8230, 1)?[0] ^ 1], 8230)?;
        assert!(recover(&f, &k, a).is_err());
        Ok(())
    }
    #[test]
    fn object_integrity() -> R<()> {
        let mut f = scratch()?;
        let keys = [random()?, random()?];
        let pin = build(&mut f, &keys)?;
        let r = mount(&f, &keys, pin)?;
        assert!(mount(&f, &[[0; 32], keys[1]], pin).is_err());
        let bytes = read(&f, r[0].start, 4112)?;
        f.write_all_at(&bytes, r[1].start)?;
        assert!(r[1].fetch(&f, 0).is_err());
        f.write_all_at(&bytes, r[0].start + 4112)?;
        assert!(r[0].fetch(&f, 1).is_err());
        Ok(())
    }
}
