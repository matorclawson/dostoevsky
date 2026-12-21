//! Isolated benchmark. One scope and one trust domain per group.
use super::*;
const ROWS: usize = 4096;
const BASE: u64 = 8192;
#[cfg(test)]
fn corpus() -> Vec<[u8; 200]> {
    generate(ROWS)
}
pub(super) fn generate(count: usize) -> Vec<[u8; 200]> {
    let terms="pending approved handoff ready latency reviewer invoice replacement history record backlog version retry delivery evidence current commit project owner customer payment account order meeting monday tuesday urgent rejected queued transfer email policy project".split_whitespace().collect::<Vec<_>>();
    let mut x = 42u64;
    (0..count)
        .map(|i| {
            let mut s = format!("item={i:08} ticket={:016x} team={} ", x, i % 43);
            while s.len() < 200 {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                s.push_str(terms[(x >> 32) as usize % terms.len()]);
                s.push(' ')
            }
            s.as_bytes()[..200].try_into().unwrap()
        })
        .collect()
}
#[derive(Copy, Clone, Debug, PartialEq)]
struct Mark {
    end: u64,
    groups: u64,
    rows: u64,
    head: Key,
}
const START: Mark = Mark {
    end: BASE,
    groups: 0,
    rows: 0,
    head: [0; 32],
};
fn protect(k: Option<&Key>, salt: &Salt, domain: &[u8], aad: &[u8], mut data: Vec<u8>) -> R<Vec<u8>> {
    if let Some(key) = k {
        return seal(&cipher(key, salt, domain)?, 0, aad, data);
    }
    let h = hash(&[domain, aad, &data].concat());
    data.extend(&h[..16]);
    Ok(data)
}
fn check(k: Option<&Key>, salt: &Salt, domain: &[u8], aad: &[u8], data: Vec<u8>) -> R<Vec<u8>> {
    if let Some(key) = k {
        return open(&cipher(key, salt, domain)?, 0, aad, data);
    }
    let n = data.len().checked_sub(16).ok_or_else(bad)?;
    if data[n..] != hash(&[domain, aad, &data[..n]].concat())[..16] {
        return Err(bad());
    }
    Ok(data[..n].to_vec())
}
fn advance(old: Mark, header: &[u8], payload: &[u8], n: u64) -> Mark {
    Mark {
        end: old.end + (header.len() + payload.len()) as u64,
        groups: old.groups + 1,
        rows: old.rows + n,
        head: hash(&[&old.head[..], header, payload].concat()),
    }
}
fn commit(f: &File, k: Option<&Key>, m: Mark, rows: &[[u8; 200]]) -> R<Mark> {
    if rows.is_empty() || rows.len() > 1024 {
        return Err(bad());
    }
    let mut data = Vec::new();
    for r in rows {
        let z = lz4_flex::block::compress(r);
        data.extend((z.len() as u16).to_be_bytes());
        data.extend(z);
    }
    data.resize(pad(data.len())?, 0);
    data.extend(b"GROUPEND");
    data.extend((m.groups + 1).to_be_bytes());
    let salt = random::<16>()?;
    let mut head = salt.to_vec();
    head.extend((data.len() as u64 + 16).to_be_bytes());
    head.extend((rows.len() as u64).to_be_bytes());
    let aad = [head.as_slice(), &m.head, &m.rows.to_be_bytes()].concat();
    let body = protect(k, &salt, b"lab.group", &aad, data)?;
    let next = advance(m, &head, &body, rows.len() as u64);
    head.extend(body);
    f.write_all_at(&head, m.end)?;
    f.sync_data()?;
    Ok(next)
}
fn checkpoint(f: &File, k: Option<&Key>, m: Mark, slot: u64) -> R<()> {
    let salt = random::<16>()?;
    let mut b = salt.to_vec();
    b.extend(slot.to_be_bytes());
    let meta = [
        &m.groups.to_be_bytes()[..],
        &m.rows.to_be_bytes(),
        &m.end.to_be_bytes(),
        &m.head,
    ]
    .concat();
    let ct = protect(k, &salt, b"lab.slot", &b, meta)?;
    b.extend(ct);
    b.resize(4096, 0);
    f.write_all_at(&b, slot * 4096)?;
    f.sync_data()
}
fn load(f: &File, k: Option<&Key>, slot: u64) -> R<Mark> {
    let b = read(f, slot * 4096, 96)?;
    if u(&b[16..]) != slot {
        return Err(bad());
    }
    let a = check(k, &b[..16].try_into().unwrap(), b"lab.slot", &b[..24], b[24..].to_vec())?;
    Ok(Mark {
        groups: u(&a),
        rows: u(&a[8..]),
        end: u(&a[16..]),
        head: a[24..].try_into().unwrap(),
    })
}
// Verify against an external expected cut and the deterministic reference corpus.
// Never silently downgrade a missing acknowledged group to a shorter prefix.
fn replay(f: &File, k: Option<&Key>, expected: Mark, rows: &[[u8; 200]]) -> R<()> {
    let mut m = START;
    while m.end < expected.end {
        let h = read(f, m.end, 32)?;
        let len = u(&h[16..]);
        let n = u(&h[24..]);
        if !(32..=300000).contains(&len)
            || !(1..=1024).contains(&n)
            || m.end + 32 + len > expected.end
            || m.rows + n > rows.len() as u64
        {
            return Err(bad());
        }
        let b = read(f, m.end + 32, len as usize)?;
        let next = advance(m, &h, &b, n);
        let aad = [h.as_slice(), &m.head, &m.rows.to_be_bytes()].concat();
        let data = check(k, &h[..16].try_into().unwrap(), b"lab.group", &aad, b)?;
        let (mut rest, end) = data.split_at(data.len() - 16);
        if &end[..8] != b"GROUPEND" || u(&end[8..]) != next.groups {
            return Err(bad());
        }
        for r in &rows[m.rows as usize..next.rows as usize] {
            let sz = u16::from_be_bytes(rest.get(..2).ok_or_else(bad)?.try_into().unwrap()) as usize;
            let mut out = [0; 200];
            if lz4_flex::block::decompress_into(rest.get(2..2 + sz).ok_or_else(bad)?, &mut out).map_err(|_| bad())?
                != 200
                || out != *r
            {
                return Err(bad());
            }
            rest = &rest[2 + sz..];
        }
        if rest.iter().any(|&b| b != 0) {
            return Err(bad());
        }
        m = next;
    }
    if m != expected {
        return Err(bad());
    }
    Ok(())
}
pub(super) fn run() -> R<()> {
    let args: Vec<_> = std::env::args().collect();
    let mode = args.get(2).ok_or_else(bad)?.as_str();
    let size: usize = args.get(3).ok_or_else(bad)?.parse().map_err(|_| bad())?;
    if !matches!(mode, "plain1" | "plain2" | "enc1" | "enc2") || ![1, 32, 64, 128, 256, 512, 1024].contains(&size) {
        return Err(bad());
    }
    let key = random()?;
    let k = mode.starts_with("enc").then_some(&key);
    let deferred = mode.ends_with('1');
    let rows = generate(if args.get(4).is_some_and(|s| s == "long") {
        102400
    } else {
        ROWS
    });
    let f = scratch()?;
    let mut m = START;
    let mut samples = Vec::with_capacity(rows.len() / size);
    let mut checkpoints = 0u64;
    let start = Instant::now();
    for batch in rows.chunks(size) {
        let t = Instant::now();
        m = commit(&f, k, m, batch)?;
        if !deferred || m.groups % 64 == 0 {
            checkpoints += 1;
            checkpoint(&f, k, m, checkpoints % 2)?
        }
        samples.push(t.elapsed().as_nanos());
    }
    if deferred && m.groups % 64 != 0 {
        checkpoints += 1;
        checkpoint(&f, k, m, checkpoints % 2)?
    }
    let total = start.elapsed().as_nanos();
    let t = Instant::now();
    if load(&f, k, checkpoints % 2)? != m {
        return Err(bad());
    }
    replay(&f, k, m, &rows)?;
    println!(
        "{} {} {} {} {}",
        total,
        t.elapsed().as_nanos(),
        m.end,
        m.groups,
        checkpoints
    );
    for dt in samples {
        println!("{dt}")
    }
    Ok(())
}
#[test]
fn deferred_recovery() -> R<()> {
    let f = scratch()?;
    let k = random()?;
    let rows = corpus();
    let a = commit(&f, Some(&k), START, &rows[..32])?;
    checkpoint(&f, Some(&k), a, 1)?;
    let b = commit(&f, Some(&k), a, &rows[32..64])?;
    assert_eq!(load(&f, Some(&k), 1)?, a);
    replay(&f, Some(&k), b, &rows)?;
    f.set_len(b.end - 1)?;
    assert!(replay(&f, Some(&k), b, &rows).is_err());
    replay(&f, Some(&k), a, &rows)?;
    Ok(())
}
#[test]
fn damaged_group() -> R<()> {
    let f = scratch()?;
    let k = random()?;
    let rows = corpus();
    let m = commit(&f, Some(&k), START, &rows[..1024])?;
    let x = read(&f, BASE + 64, 1)?;
    f.write_all_at(&[x[0] ^ 1], BASE + 64)?;
    assert!(replay(&f, Some(&k), m, &rows).is_err());
    Ok(())
}

// The caller pins the outer directory and supplies only a requested scope key.
struct Routes {
    id: Salt,
    entries: BTreeMap<Salt, [u8; 64]>,
}
impl Routes {
    fn load(f: &File, c: usize, pin: Key) -> R<Self> {
        if !(1..=128).contains(&c) {
            return Err(bad());
        }
        let size = 16 + 64 * c;
        let dir = read(f, 0, size)?;
        if hash(&dir) != pin || f.metadata()?.len() != (size + TOTAL * (PAGE + 16)) as u64 {
            return Err(bad());
        }
        let mut entries = BTreeMap::new();
        for (i, e) in dir[16..].chunks_exact(64).enumerate() {
            if u(&e[16..]) != (size + TOTAL * i / c * (PAGE + 16)) as u64
                || entries
                    .insert(e[..16].try_into().unwrap(), e.try_into().unwrap())
                    .is_some()
            {
                return Err(bad());
            }
        }
        Ok(Self {
            id: dir[..16].try_into().unwrap(),
            entries,
        })
    }
    fn authorize(&self, k: &Key) -> R<Reader> {
        let tag = derive(k, &self.id, b"route")?;
        let e = self.entries.get::<[u8]>(&tag[..16]).ok_or_else(bad)?;
        let g = open(&cipher(k, &self.id, b"guide")?, 0, &e[..24], e[24..].to_vec())?;
        let count = u(&g);
        let start = u(&e[16..]);
        let c = self.entries.len();
        let i = ((start as usize - 16 - 64 * c) / (PAGE + 16) * c).div_ceil(TOTAL);
        if count != (TOTAL * (i + 1) / c - TOTAL * i / c) as u64 || g[8..] != derive(k, &self.id, b"fence")?[..16] {
            return Err(bad());
        }
        Ok(Reader {
            start,
            count,
            ctx: cipher(k, &self.id, b"page")?,
            tag,
        })
    }
}
pub(super) fn lazy() -> R<()> {
    for c in [1, 5, 16, 50, 128] {
        let mut f = scratch()?;
        let keys = (0..c).map(|_| random()).collect::<R<Vec<Key>>>()?;
        let pin = build(&mut f, &keys)?;
        let key = keys[c - 1];
        drop(keys);
        for w in 0..30 {
            let t = Instant::now();
            let dir = Routes::load(&f, c, pin)?;
            let dir_ns = t.elapsed().as_nanos();
            let t = Instant::now();
            let reader = dir.authorize(&key)?;
            let auth = t.elapsed().as_nanos();
            let t = Instant::now();
            reader.fetch(&f, 0)?;
            let fetch = t.elapsed().as_nanos();
            println!("lazy-{c},{w},{dir_ns},{auth},{fetch}");
        }
    }
    Ok(())
}
#[test]
fn only_authorized_guide() {
    let mut f = scratch().unwrap();
    let keys = [random().unwrap(), random().unwrap()];
    let pin = build(&mut f, &keys).unwrap();
    let dir = Routes::load(&f, 2, pin).unwrap();
    assert!(dir.authorize(&[0; 32]).is_err());
    dir.authorize(&keys[1]).unwrap().fetch(&f, 0).unwrap();
    // A malformed unrequested guide still covered by a test pin is never decrypted.
    let mut d = read(&f, 0, 144).unwrap();
    d[44] ^= 1;
    f.write_all_at(&d, 0).unwrap();
    assert!(Routes::load(&f, 2, pin).is_err());
    let d = Routes::load(&f, 2, hash(&d)).unwrap();
    assert!(d.authorize(&keys[0]).is_err());
    d.authorize(&keys[1]).unwrap().fetch(&f, 0).unwrap();
}
