//! Research-only, single writer. The per-store root key is supplied at open.
//! A verified cut is a recoverable prefix, not proof of client acknowledgement.
use super::*;
include!("../../wal18.inc");
pub(super) fn run() -> R<()> {
    let n: u64 = std::env::args().nth(2).ok_or_else(bad)?.parse().map_err(|_| bad())?;
    let f = scratch()?;
    let k = random()?;
    let mut s = initialize(&f, &k)?;
    for id in 1..=n {
        append(&f, &k, &mut s, 1, ((id - 1) / W as u64) << 32 | id, &id.to_be_bytes())?;
    }
    for wave in 0..30 {
        let t = Instant::now();
        let r = recover(&f, &k)?;
        let elapsed = t.elapsed().as_nanos();
        if s != r.state {
            return Err(bad());
        }
        println!("{wave},{},{},{},{},{}", n, r.replayed, s.recent.len(), s.end, elapsed);
    }
    resume(&f, &k, recover(&f, &k)?)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fill(f: &File, k: &Key, n: u64) -> R<State> {
        let mut s = initialize(f, k)?;
        for i in 0..n {
            append(f, k, &mut s, 1, ((i / 32) << 32) | i, &i.to_be_bytes())?;
        }
        Ok(s)
    }
    #[test]
    fn bounded_epochs() -> R<()> {
        let f = scratch()?;
        let k = random()?;
        let mut s = fill(&f, &k, 63)?;
        assert_eq!(s.recent.len(), 63);
        let mut after = recover(&f, &k)?.state;
        assert_eq!(s, after);
        assert_eq!(append(&f, &k, &mut after, 1, 0, &0u64.to_be_bytes())?, 1);
        assert!(append(&f, &k, &mut after, 1, 0, b"changed").is_err());
        assert!(append(&f, &k, &mut after, 1, 2 << 32, b"future").is_err());
        append(&f, &k, &mut s, 2, (1 << 32) | 32, b"other scope")?;
        let mut s = recover(&f, &k)?.state;
        assert_eq!(s.recent.len(), 32);
        assert!(append(&f, &k, &mut s, 1, 0, &0u64.to_be_bytes()).is_err());
        assert_eq!(append(&f, &k, &mut s, 2, (1 << 32) | 32, b"other scope")?, 64);
        Ok(())
    }
    #[test]
    fn checkpoint_fallback() -> R<()> {
        let f = scratch()?;
        let k = random()?;
        let s = fill(&f, &k, 47)?;
        f.write_all_at(&[0; 4096], 4096)?;
        let r = recover(&f, &k)?;
        assert_eq!(r.state, s);
        assert_eq!(r.replayed, 47);
        assert!(resume(&f, &k, r).is_err());
        assert!(recover(&f, &random()?).is_err());
        Ok(())
    }
    #[test]
    fn bad_tail_fails_closed() -> R<()> {
        let f = scratch()?;
        let k = random()?;
        let s = fill(&f, &k, 33)?;
        for pos in [s.end - 1, s.end - 70] {
            let old = read(&f, pos, 1)?;
            f.write_all_at(&[old[0] ^ 1], pos)?;
            assert!(recover(&f, &k).is_err());
            f.write_all_at(&old, pos)?;
        }
        f.set_len(s.end - 1)?;
        let r = recover(&f, &k)?;
        assert_eq!(r.state.seq, 32);
        assert!(r.incomplete > 0);
        assert!(resume(&f, &k, r).is_err());
        Ok(())
    }
    #[test]
    fn torn_prefixes() -> R<()> {
        let f = scratch()?;
        let k = random()?;
        let s = fill(&f, &k, 3)?;
        let b = frame(&k, &s, 1, 3, b"pending")?;
        for i in 1..b.len() {
            f.write_all_at(&b[..i], s.end)?;
            let r = recover(&f, &k)?;
            assert_eq!(r.state, s);
            assert_eq!(r.incomplete, i as u64);
        }
        Ok(())
    }
    #[test]
    fn kill_child() -> R<()> {
        let Some(path) = std::env::var_os("LAB423_PATH") else {
            return Ok(());
        };
        let f = OpenOptions::new().read(true).write(true).open(path)?;
        if f.metadata()?.len() != 0 {
            return Err(bad());
        }
        let k = [7; 32];
        let s = fill(&f, &k, 35)?;
        let b = frame(&k, &s, 1, (1 << 32) | 35, b"new group")?;
        match std::env::var("LAB423_MODE").unwrap().as_str() {
            "partial" => {
                f.write_all_at(&b[..60], s.end)?;
                f.sync_data()?;
            }
            "synced" => {
                f.write_all_at(&b, s.end)?;
                f.sync_data()?;
            }
            _ => {}
        }
        println!("READY423");
        std::io::Write::flush(&mut std::io::stdout())?;
        loop {
            std::thread::park()
        }
    }
    #[test]
    fn sigkill_reopen() -> R<()> {
        use std::{
            io::BufRead,
            os::unix::process::ExitStatusExt,
            process::{Command, Stdio},
        };
        for mode in ["before", "partial", "synced"] {
            let path = std::env::temp_dir().join(format!("dost423-{:x}", u(&random::<8>()?)));
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .mode(0o600)
                .create_new(true)
                .open(&path)?;
            drop(f);
            let mut child = Command::new(std::env::current_exe()?)
                .args(["--exact", "recovery::tests::kill_child", "--nocapture"])
                .env("LAB423_PATH", &path)
                .env("LAB423_MODE", mode)
                .stdout(Stdio::piped())
                .spawn()?;
            let ready = std::io::BufReader::new(child.stdout.take().unwrap())
                .lines()
                .any(|l| l.unwrap().contains("READY423"));
            assert!(ready);
            child.kill()?;
            assert_eq!(child.wait()?.signal(), Some(9));
            let f = OpenOptions::new().read(true).write(true).open(&path)?;
            std::fs::remove_file(&path)?;
            let k = [7; 32];
            let r = recover(&f, &k)?;
            assert_eq!(r.state.seq, if mode == "synced" { 36 } else { 35 });
            assert_eq!(r.incomplete, if mode == "partial" { 60 } else { 0 });
            if mode == "synced" {
                let mut s = resume(&f, &k, r)?;
                let len = f.metadata()?.len();
                assert_eq!(append(&f, &k, &mut s, 1, (1 << 32) | 35, b"new group")?, 36);
                assert_eq!(f.metadata()?.len(), len);
            }
        }
        Ok(())
    }
}

// Compare the lab's journal envelope on the grouped workload without indexing.
pub(super) fn wave() -> R<()> {
    let size: usize = std::env::args().nth(2).ok_or_else(bad)?.parse().map_err(|_| bad())?;
    if !matches!(size, 128 | 256) {
        return Err(bad());
    }
    let f = scratch()?;
    let k = random()?;
    let mut s = initialize(&f, &k)?;
    let rows = grouped::generate(102400);
    let mut times = Vec::with_capacity(rows.len() / size);
    let start = Instant::now();
    for (i, chunk) in rows.chunks_exact(size).enumerate() {
        let t = Instant::now();
        let mut data = Vec::new();
        for row in chunk {
            let z = lz4_flex::block::compress(row);
            data.extend((z.len() as u16).to_be_bytes());
            data.extend(z);
        }
        data.resize(pad(data.len())?, 0);
        data.extend((size as u64).to_be_bytes());
        let gid = ((i as u64 / W as u64) << 32) | i as u64;
        append(&f, &k, &mut s, 1, gid, &data)?;
        times.push(t.elapsed().as_nanos());
    }
    // A partial epoch remains replayable. No supplemental checkpoint here.
    let elapsed = start.elapsed().as_nanos();
    let t = Instant::now();
    let r = recover(&f, &k)?;
    let recover_ns = t.elapsed().as_nanos();
    if r.state != s || r.incomplete != 0 {
        return Err(bad());
    }
    println!("{} {} {} {}", elapsed, recover_ns, r.replayed, s.end);
    for ns in times {
        println!("{ns}")
    }
    Ok(())
}

#[cfg(feature = "native-live")]
#[path = "recovery/integrated.rs"]
pub(super) mod integrated;
#[cfg(feature = "native-live")]
pub(super) use integrated::bench;

// Single exclusive writer. The approver independently pins both the accepted
// cut and the exact incomplete bytes. Never authorize from discovery alone.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Approval {
    seq: u64,
    end: u64,
    head: Key,
    tail: Key,
}
fn inspect_tail(f: &File, k: &Key) -> R<(Approval, Vec<u8>)> {
    let r = recover(f, k)?;
    if r.incomplete == 0 || r.incomplete > (MAX + HEADER + 80) as u64 || r.replayed >= W as u64 {
        return Err(bad());
    }
    let bytes = read(f, r.state.end, r.incomplete as usize)?;
    Ok((
        Approval {
            seq: r.state.seq,
            end: r.state.end,
            head: r.state.head,
            tail: hash(&bytes),
        },
        bytes,
    ))
}
fn reconcile_tail(f: &File, k: &Key, dir: &std::path::Path, approved: Approval, stop_after_evidence: bool) -> R<State> {
    let (actual, tail) = inspect_tail(f, k)?;
    if actual != approved {
        return Err(bad());
    }
    let header = [
        b"Q424-CUT".as_slice(),
        &actual.seq.to_be_bytes(),
        &actual.end.to_be_bytes(),
        &actual.head,
        &actual.tail,
    ]
    .concat();
    let salt = random::<16>()?;
    let proof = seal(&cipher(k, &salt, b"q424")?, 0, &header, tail)?;
    let path = dir.join(format!("quarantine-{}", dostoevsky_format::sha256::hex(&salt)));
    let receipt = OpenOptions::new()
        .mode(0o600)
        .create_new(true)
        .write(true)
        .read(true)
        .open(path)?;
    receipt.write_all_at(&[salt.as_slice(), &header, &proof].concat(), 0)?;
    receipt.sync_all()?;
    File::open(dir)?.sync_all()?;
    if stop_after_evidence {
        return Err(io::Error::other("interrupted before cut"));
    }
    if inspect_tail(f, k)?.0 != approved {
        return Err(bad());
    }
    f.set_len(actual.end)?;
    f.sync_all()?;
    resume(f, k, recover(f, k)?)
}
pub(super) fn reconciliation_demo() -> R<()> {
    let dir = std::env::temp_dir().join(format!("q424-{:x}", u(&random::<8>()?)));
    std::fs::create_dir(&dir)?;
    let k = random()?;
    let f = scratch()?;
    let mut s = initialize(&f, &k)?;
    append(&f, &k, &mut s, 2, 1, b"good")?;
    let b = frame_mode(false, &k, &s, 2, 2, b"pending")?;
    f.write_all_at(&b[..59], s.end)?;
    f.sync_data()?;
    let (a, _) = inspect_tail(&f, &k)?;
    f.write_all_at(&b[..60], s.end)?;
    assert!(reconcile_tail(&f, &k, &dir, a, false).is_err());
    let (a, _) = inspect_tail(&f, &k)?;
    assert!(reconcile_tail(&f, &k, &dir, a, true).is_err());
    assert_eq!(inspect_tail(&f, &k)?.0, a);
    let mut next = reconcile_tail(&f, &k, &dir, a, false)?;
    assert_eq!(next, s);
    assert_eq!(append(&f, &k, &mut next, 2, 2, b"replacement")?, 2);
    assert!(reconcile_tail(&f, &k, &dir, a, false).is_err());
    assert_eq!(recover(&f, &k)?.state, next);
    for file in dostoevsky_core::goos::read_dir(&dir).map_err(std::io::Error::from)? {
        let data = std::fs::read(dir.join(&file.name))?;
        let ctx = cipher(&k, &data[..16].try_into().unwrap(), b"q424")?;
        assert_eq!(open(&ctx, 0, &data[16..104], data[104..].to_vec())?, b[..60]);
    }
    dostoevsky_core::goos::remove_all(&dir)?;
    println!("stale refusal, interrupted evidence, authenticated quarantine and resumed append passed");
    Ok(())
}
#[test]
fn reconcile_interruption() -> R<()> {
    reconciliation_demo()
}
#[cfg(all(feature = "native-live", feature = "codec-probe"))]
pub(super) use integrated::profile426;
#[cfg(feature = "native-live")]
pub(super) use integrated::stream425;

// Opaque payload suffix inside authenticated checkpoint padding. Only the
// indexed fixture interprets it as a count and chain.
#[test]
fn checkpoint_carries_group_suffix() -> R<()> {
    let k = random()?;
    let f = scratch()?;
    let mut s = initialize(&f, &k)?;
    for i in 0..33u64 {
        let mut body = vec![0; 200];
        body.extend((i + 1).to_be_bytes());
        body.extend([i as u8; 32]);
        append(&f, &k, &mut s, 0, ((i / 32) << 32) | i, &body)?;
        if i >= 30 {
            let r = recover(&f, &k)?;
            assert_eq!(r.replayed, (i + 1) % 32);
            assert_eq!(r.state.suffix, body[200..]);
        }
    }
    Ok(())
}
