use super::*;
use dostoevsky_core::node::Context;
use dostoevsky_format::sha256;
use dostoevsky_memory::{index::segments::SegmentWriter, PreparedPut};
use std::fs;
fn err(e: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{e:?}"))
}
fn docs(scope: u64, data: &[u8]) -> R<Vec<PreparedPut>> {
    if data.is_empty() || data.len() % 200 != 0 {
        return Err(bad());
    }
    data.chunks_exact(200)
        .map(|row| {
            let key = std::str::from_utf8(&row[5..13]).map_err(err)?;
            let h = sha256::hex(&sha256::digest(row));
            PreparedPut::from_bytes(&format!("lab/c{scope}/d{key}/r/{h}"), &h, row, 1, "doc").map_err(err)
        })
        .collect()
}
pub(in super::super) fn bench() -> R<()> {
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() != 5 {
        return Err(bad());
    }
    let plain = match args[2].as_str() {
        "enc" => false,
        "plain" => true,
        _ => return Err(bad()),
    };
    let b: usize = args[3].parse().map_err(err)?;
    let c: usize = args[4].parse().map_err(err)?;
    if !matches!(b, 256 | 512) || !matches!(c, 1 | 16 | 128) {
        return Err(bad());
    }
    let root = std::env::temp_dir().join(format!("idx424-{:x}", u(&random::<8>()?)));
    fs::create_dir(&root)?;
    let result = (|| {
        let path = root.join("projection");
        let ctx = Context::background();
        let w = SegmentWriter::open(&path, &ctx).map_err(err)?;
        let key = random()?;
        let wal = root.join("groups");
        let f = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&wal)?;
        let mut state = initialize(&f, &key)?;
        let rows = grouped::generate(102400);
        let mut holds = Vec::new();
        let start = Instant::now();
        for (i, chunk) in rows.chunks_exact(b).enumerate() {
            let t = Instant::now();
            let scope = (i % c) as u64;
            let data = chunk.as_flattened();
            let puts = docs(scope, data)?;
            let gid = ((i as u64 / W as u64) << 32) | i as u64;
            append_mode(plain, &f, &key, &mut state, scope, gid, data)?;
            let mid = t.elapsed().as_nanos();
            let ids = w.publish_batch(&ctx, puts).map_err(err)?;
            if ids.len() != b || ids[0] != (i * b) as i64 {
                return Err(bad());
            }
            holds.push((t.elapsed().as_nanos(), mid));
        }
        let pub_ns = start.elapsed().as_nanos();
        w.flush().map_err(err)?;
        let hist_ns = start.elapsed().as_nanos();
        drop(w.drain_delta(&ctx).map_err(err)?);
        let total = start.elapsed().as_nanos();
        drop(w);
        drop(f);
        let t = Instant::now();
        let f = File::open(&wal)?;
        let rec = recover_mode(plain, |_, _| Ok(()), &f, &key)?;
        let wal_ns = t.elapsed().as_nanos();
        if rec.state != state || rec.incomplete > 0 {
            return Err(bad());
        }
        let w = SegmentWriter::open(&path, &ctx).map_err(err)?;
        let live = w.drain_delta(&ctx).map_err(err)?;
        let reopen = t.elapsed().as_nanos();
        for i in 0..c {
            let term = format!("{:08}", i * b);
            let prefix = format!("lab/c{i}");
            let a = w.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
            let l = live.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
            assert_eq!(a.results.len(), 1);
            assert_eq!(a.results, l.results);
            assert_eq!(w.fetch_checked(&a, &ctx).map_err(err)?[0], rows[i * b])
        }
        println!("{pub_ns} {hist_ns} {total} {wal_ns} {reopen} {}", rec.replayed);
        for (hold, mid) in holds {
            println!("{hold} {mid}")
        }
        Ok(())
    })();
    dostoevsky_core::goos::remove_all(&root)?;
    result
}

// Crash after the WAL sync but before native publication. The dual writer
// stops on the first error and issues no later group until catch-up.
#[cfg(test)]
fn catch_up(f: &File, k: &Key, w: &SegmentWriter, ctx: &Context) -> R<()> {
    let cut = recover(f, k)?;
    if cut.incomplete != 0 {
        return Err(bad());
    }
    if cut.state.seq == 0 {
        return Ok(());
    }
    let base = slot(f, k, ((cut.state.seq - 1) / W as u64) % 2)?;
    if base.seq != (cut.state.seq - 1) / W as u64 * W as u64 {
        return Err(bad());
    }
    let mut last = None;
    let r = replay_from(
        false,
        |scope, data| {
            last = Some(docs(scope, data)?);
            Ok(())
        },
        f,
        k,
        base,
    )?;
    if cut.state != r.state || r.incomplete != 0 {
        return Err(bad());
    }
    w.publish_batch(ctx, last.ok_or_else(bad)?).map_err(err)?;
    w.flush().map_err(err)?;
    w.drain_delta(ctx).map_err(err)?;
    Ok(())
}
#[test]
fn checkpoint_gap_retries() -> R<()> {
    let path = std::env::temp_dir().join(format!("gap424-{:x}", u(&random::<8>()?)));
    let f = scratch()?;
    let k = random()?;
    let mut s = initialize(&f, &k)?;
    let ctx = Context::background();
    let rows = grouped::generate(33);
    let w = SegmentWriter::open(&path, &ctx).map_err(err)?;
    for (i, row) in rows.iter().enumerate() {
        append(&f, &k, &mut s, 1, ((i as u64 / 32) << 32) | i as u64, row)?;
        if i < 31 {
            w.publish_batch(&ctx, docs(1, row)?).map_err(err)?;
        } else {
            for _ in 0..2 {
                catch_up(&f, &k, &w, &ctx)?;
            }
            let term = format!("{i:08}");
            let live = w.delta_snapshot(&ctx).map_err(err)?;
            let page = live.search(&ctx, &[&term], "", 2).map_err(err)?;
            assert_eq!(page.results.len(), 1);
            assert_eq!(w.fetch_checked(&page, &ctx).map_err(err)?[0], *row);
        }
    }
    drop(w);
    dostoevsky_core::goos::remove_all(&path)
}

// Single native WAL. A trusted caller must retain the latest receipt independently.
fn receipt(key: &Key, end: u64, chain: &Key) -> Key {
    use aws_lc_rs::hmac;
    let mut mac = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key));
    mac.update(b"lab425-native-cut");
    mac.update(&end.to_be_bytes());
    mac.update(chain);
    mac.sign().as_ref().try_into().unwrap()
}
fn scrub(path: &std::path::Path, key: &Key, b: usize, pins: &[Key]) -> R<()> {
    let node = dostoevsky_memory::open_existing(path).map_err(err)?.ok_or_else(bad)?;
    let mut chain = [0; 32];
    let mut count = 0usize;
    let mut mismatch = false;
    dostoevsky_memory::visit_snapshot(&node, None, |r, _, _, _| {
        if r.offset != count as i64 {
            mismatch = true;
        }
        let mut h = sha256::Hasher::new();
        h.write(&chain);
        h.write(&(r.offset as u64).to_be_bytes());
        for field in [r.key.as_bytes(), r.id.as_bytes(), r.value.get().unwrap()] {
            h.write(&(field.len() as u32).to_be_bytes());
            h.write(field);
        }
        chain = h.sum();
        count += 1;
        if count % b == 0 && pins.get(count / b - 1) != Some(&receipt(key, count as u64, &chain)) {
            mismatch = true;
        }
    })
    .map_err(err)?;
    if mismatch || count != pins.len() * b || count == 0 {
        return Err(bad());
    }
    Ok(())
}
pub(in super::super) fn stream425() -> R<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 5 {
        return Err(bad());
    }
    let mode = args[2].as_str();
    let b: usize = args[3].parse().map_err(err)?;
    let c: usize = args[4].parse().map_err(err)?;
    if !matches!(b, 256 | 512 | 1024)
        || !matches!(c, 1 | 16 | 128)
        || !matches!(mode, "native" | "dual" | "stream" | "dualstream" | "pinned")
    {
        return Err(bad());
    }
    let root = std::env::temp_dir().join(format!("wave425-{:x}", u(&random::<8>()?)));
    fs::create_dir(&root)?;
    let result = (|| {
        let ctx = Context::background();
        let path = root.join("native");
        let w = SegmentWriter::open(&path, &ctx).map_err(err)?;
        let rows = grouped::generate(102400);
        let k = random()?;
        let pin_key = random()?;
        let mut wal = if mode.starts_with("dual") {
            let f = scratch()?;
            let state = initialize(&f, &k)?;
            Some((f, state))
        } else {
            None
        };
        let streaming = matches!(mode, "stream" | "dualstream" | "pinned");
        let mut pins = Vec::with_capacity(rows.len() / b);
        let mut parts = Vec::with_capacity(rows.len() / b);
        let mut done = Vec::with_capacity(rows.len() / b);
        let mut failure = None;
        let mut prepare = |i: usize, chunk: &[[u8; 200]]| -> R<_> {
            let now = Instant::now();
            let scope = (i % c) as u64;
            let puts = docs(scope, chunk.as_flattened())?;
            let prep = now.elapsed().as_nanos();
            if let Some((f, s)) = wal.as_mut() {
                append(
                    f,
                    &k,
                    s,
                    scope,
                    ((i as u64 / W as u64) << 32) | i as u64,
                    chunk.as_flattened(),
                )?;
            }
            parts.push((now, prep, now.elapsed().as_nanos() - prep));
            Ok(puts)
        };
        let start;
        if streaming {
            let mut l = w
                .into_managed_live(&ctx)
                .map_err(err)?
                .with_semantic_edits()
                .map_err(err)?
                .with_background_keys()
                .map_err(err)?;
            start = Instant::now();
            let batches = rows
                .chunks_exact(b)
                .enumerate()
                .map_while(|(i, chunk)| match prepare(i, chunk) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        failure = Some(e);
                        None
                    }
                });
            l.observe_stream(&ctx, batches, |end, chain| {
                if mode == "pinned" {
                    pins.push(receipt(&pin_key, end, &chain))
                }
                done.push(Instant::now());
            })
            .map_err(err)?;
            if let Some(e) = failure {
                return Err(e);
            }
            drop(l);
        } else {
            start = Instant::now();
            for (i, chunk) in rows.chunks_exact(b).enumerate() {
                let puts = prepare(i, chunk)?;
                let ids = w.publish_batch(&ctx, puts).map_err(err)?;
                if ids.len() != b || ids[0] != (i * b) as i64 {
                    return Err(bad());
                }
                done.push(Instant::now());
            }
            w.flush().map_err(err)?;
            drop(w.drain_delta(&ctx).map_err(err)?);
            drop(w);
        }
        if mode == "pinned" {
            let pin = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(root.join("CUT425"))?;
            pin.write_all_at(pins.as_flattened(), 0)?;
            pin.sync_all()?;
            File::open(&root)?.sync_all()?;
        }
        let total = start.elapsed().as_nanos();
        if done.len() != rows.len() / b {
            return Err(bad());
        }
        let mut verify = 0;
        if mode == "pinned" {
            let t = Instant::now();
            if fs::read(root.join("CUT425"))? != pins.as_flattened() {
                return Err(bad());
            }
            scrub(&path, &pin_key, b, &pins)?;
            verify = t.elapsed().as_nanos();
        }
        let t = Instant::now();
        if let Some((f, s)) = wal {
            if recover(&f, &k)?.state != s {
                return Err(bad());
            }
        }
        let w = SegmentWriter::open(&path, &ctx).map_err(err)?;
        let live = w.drain_delta(&ctx).map_err(err)?;
        let reopen = t.elapsed().as_nanos();
        for i in 0..c {
            let term = format!("{:08}", i * b);
            let prefix = format!("lab/c{i}");
            let a = w.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
            let l = live.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
            if a.results.len() != 1
                || a.results != l.results
                || w.fetch_checked(&a, &ctx).map_err(err)?[0] != rows[i * b]
            {
                return Err(bad());
            }
        }
        println!(
            "{} {total} {verify} {reopen}",
            done.last().unwrap().duration_since(start).as_nanos()
        );
        for ((at, p, a), end) in parts.into_iter().zip(done) {
            println!("{} {p} {a}", end.duration_since(at).as_nanos())
        }
        Ok(())
    })();
    dostoevsky_core::goos::remove_all(&root)?;
    result
}

#[test]
fn native_cut_requires_correct_chain_and_length() -> R<()> {
    let path = std::env::temp_dir().join(format!("native425-{:x}", u(&random::<8>()?)));
    let ctx = Context::background();
    let k = random()?;
    let mut w = SegmentWriter::open(&path, &ctx)
        .map_err(err)?
        .into_managed_live(&ctx)
        .map_err(err)?;
    let rows = grouped::generate(8);
    let mut pins = vec![];
    let batches = rows.chunks_exact(4).map(|r| docs(7, r.as_flattened()).unwrap());
    w.observe_stream(&ctx, batches, |n, h| pins.push(receipt(&k, n, &h)))
        .map_err(err)?;
    drop(w);
    assert_eq!(pins.len(), 2);
    scrub(&path, &k, 4, &pins)?;
    assert!(scrub(&path, &k, 4, &pins[..1]).is_err());
    assert!(scrub(&path, &random()?, 4, &pins).is_err());
    pins[0][0] ^= 1;
    assert!(scrub(&path, &k, 4, &pins).is_err());
    dostoevsky_core::goos::remove_all(&path)
}

#[cfg(feature = "codec-probe")]
fn fast_docs(scope: u64, data: &[u8]) -> R<Vec<PreparedPut>> {
    if data.is_empty() || data.len() % 200 != 0 {
        return Err(bad());
    }
    data.chunks_exact(200)
        .map(|row| {
            let key = std::str::from_utf8(&row[5..13]).map_err(err)?;
            PreparedPut::from_content(&format!("lab/c{scope}/d{key}"), row, 1, "doc").map_err(err)
        })
        .collect()
}
#[cfg(feature = "codec-probe")]
fn read_cut(data: &[u8], count: u64) -> R<Key> {
    if data.len() < 240 || (data.len() - 40) % 200 != 0 || u(&data[data.len() - 40..]) != count {
        return Err(bad());
    }
    Ok(data[data.len() - 32..].try_into().unwrap())
}
#[cfg(feature = "codec-probe")]
pub(in super::super) fn profile426() -> R<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 4 {
        return Err(bad());
    }
    let mode = args[2].as_str();
    let b: usize = args[3].parse().map_err(err)?;
    let newer = args[1] == "profile428";
    let single = newer && mode.starts_with("single");
    let timed = mode.ends_with("timed");
    let profile = args[1] == "profile427" || newer;
    let packed = single || mode.starts_with("dual") || mode == "lz4" || mode == "authority";
    let sealed = mode == "sealed" || packed;
    if !(if newer {
        matches!(mode, "once" | "dual" | "single" | "single-timed" | "dual-timed")
    } else if profile {
        matches!(mode, "once" | "off" | "sealed" | "lz4" | "authority")
    } else {
        matches!(mode, "base" | "once" | "sealed" | "serial")
    }) || !matches!(b, 256 | 512 | 1024)
    {
        return Err(bad());
    }
    const N: usize = 135168;
    let root = std::env::temp_dir().join(format!("wave426-{:x}", u(&random::<8>()?)));
    fs::create_dir(&root)?;
    let result = (|| {
        let ctx = Context::background();
        let path = root.join("projection");
        let w = SegmentWriter::open(&path, &ctx).map_err(err)?;
        if mode == "serial" {
            let rows = grouped::generate(N);
            let mut trace = Vec::with_capacity(N / b);
            let start = Instant::now();
            for (i, chunk) in rows.chunks_exact(b).enumerate() {
                let t = Instant::now();
                let puts = docs((i % 128) as u64, chunk.as_flattened())?;
                let p = t.elapsed().as_nanos();
                let ids = w.publish_batch(&ctx, puts).map_err(err)?;
                let hold = t.elapsed().as_nanos();
                if ids.len() != b || ids[0] != (i * b) as i64 {
                    return Err(bad());
                }
                trace.push((hold, p, dostoevsky_memory::index::segments::last_lab_stages()));
            }
            let pub_ns = start.elapsed().as_nanos();
            w.flush().map_err(err)?;
            drop(w.drain_delta(&ctx).map_err(err)?);
            drop(w);
            let total = start.elapsed().as_nanos();
            let t = Instant::now();
            let w = SegmentWriter::open(&path, &ctx).map_err(err)?;
            let live = w.drain_delta(&ctx).map_err(err)?;
            let reopen = t.elapsed().as_nanos();
            for i in 0..128 {
                let term = format!("{:08}", i * b);
                let prefix = format!("lab/c{i}");
                let a = w.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
                let l = live.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
                if a.results.len() != 1
                    || a.results != l.results
                    || w.fetch_checked(&a, &ctx).map_err(err)?[0] != rows[i * b]
                {
                    return Err(bad());
                }
            }
            println!("{pub_ns} {total} 0 {reopen} 0");
            for (hold, p, [core, n, sync, apply]) in trace {
                println!("{hold} {p} 0 0 0 {core} {n} {sync} {apply}")
            }
            return Ok(());
        }
        let mut l = w
            .into_managed_live(&ctx)
            .map_err(err)?
            .with_semantic_edits()
            .map_err(err)?
            .with_background_keys()
            .map_err(err)?;
        let rows = grouped::generate(N);
        let k = random()?;
        let log = root.join("source");
        let mut wal = if sealed {
            let f = OpenOptions::new()
                .create_new(true)
                .mode(0o600)
                .read(true)
                .write(true)
                .open(&log)?;
            let s = initialize(&f, &k)?;
            File::open(&root)?.sync_all()?;
            Some((f, s))
        } else {
            None
        };
        let mut chain = [0; 32];
        let mut starts = Vec::with_capacity(N / b);
        let mut ends = Vec::with_capacity(N / b);
        let mut stages = Vec::with_capacity(N / b);
        let mut fail = None;
        let start = Instant::now();
        let batches = rows.chunks_exact(b).enumerate().map_while(|(i, chunk)| {
            let step = (|| -> R<_> {
                let t = Instant::now();
                let scope = (i % 128) as u64;
                let data = chunk.as_flattened();
                let docs = if mode == "base" {
                    docs(scope, data)?
                } else {
                    fast_docs(scope, data)?
                };
                let p = t.elapsed().as_nanos();
                if let Some((f, s)) = wal.as_mut() {
                    chain = PreparedPut::fresh_cut(&docs, (i * b) as u64, chain).map_err(err)?;
                    let mut payload = if packed { pack427(data) } else { data.to_vec() };
                    payload.extend((((i + 1) * b) as u64).to_be_bytes());
                    payload.extend(chain);
                    append(f, &k, s, scope, ((i as u64 / W as u64) << 32) | i as u64, &payload)?;
                }
                starts.push((t, p, t.elapsed().as_nanos() - p, chain));
                Ok(docs)
            })();
            match step {
                Ok(d) => Some(d),
                Err(e) => {
                    fail = Some(e);
                    None
                }
            }
        });
        if mode == "authority" {
            for batch in batches {
                drop(batch);
            }
            if let Some(e) = fail {
                return Err(e);
            }
            let elapsed = start.elapsed().as_nanos();
            let (file, cut) = wal.take().ok_or_else(bad)?;
            drop(file);
            let disk = fs::metadata(&log)?.len();
            let read = File::open(&log)?;
            let restore = Instant::now();
            let mut seen = 0usize;
            let mut prev = [0; 32];
            let recovered = replay_scan(
                false,
                |scope, payload| {
                    let raw = unpack427(payload, b)?;
                    if scope != (seen % 128) as u64 || raw != rows[seen * b..(seen + 1) * b].as_flattened() {
                        return Err(bad());
                    }
                    let items = fast_docs(scope, &raw)?;
                    prev = PreparedPut::fresh_cut(&items, (seen * b) as u64, prev).map_err(err)?;
                    if prev
                        != read_cut(
                            &[raw.as_slice(), &payload[payload.len() - 40..]].concat(),
                            ((seen + 1) * b) as u64,
                        )?
                    {
                        return Err(bad());
                    }
                    l.publish_batch(&ctx, items).map_err(err)?;
                    seen += 1;
                    Ok(())
                },
                &read,
                &k,
                State::empty(),
                false,
            )?;
            if seen != N / b || recovered.incomplete != 0 || recovered.state.head != cut.head || prev != chain {
                return Err(bad());
            }
            l.flush().map_err(err)?;
            drop(l);
            let reopened = SegmentWriter::open(&path, &ctx).map_err(err)?;
            let current = reopened.drain_delta(&ctx).map_err(err)?;
            for j in 0..128 {
                let term = format!("{:08}", j * b);
                let prefix = format!("lab/c{j}");
                let page = reopened.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
                let live = current.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
                if page.snapshot != format!("{N}:{}", sha256::hex(&chain))
                    || page.snapshot != live.snapshot
                    || page.results.len() != 1
                    || page.results != live.results
                    || reopened.fetch_checked(&page, &ctx).map_err(err)?[0] != rows[j * b]
                {
                    return Err(bad());
                }
            }
            println!("{elapsed} {} {disk} {seen}", restore.elapsed().as_nanos());
            return Ok(());
        }
        let ([joined, drained, flushed], trace) = if newer {
            l.measure428(
                &ctx,
                batches,
                |count, h| ends.push((Instant::now(), count, h)),
                |s| stages.push(s),
                single,
                timed,
            )
            .map_err(err)?
        } else {
            let times = l
                .measure427(
                    &ctx,
                    batches,
                    |count, h| ends.push((Instant::now(), count, h)),
                    |s| {
                        let mut v = [0; 14];
                        v[..9].copy_from_slice(&s);
                        stages.push(v)
                    },
                    mode != "off",
                )
                .map_err(err)?;
            drop(l);
            (times, [0; 9])
        };
        if let Some(e) = fail {
            return Err(e);
        }
        drop(wal);
        let total = start.elapsed().as_nanos();
        if starts.len() != N / b || ends.len() != N / b || stages.len() != N / b {
            return Err(bad());
        }
        let mut source_ns = 0;
        let mut replayed = 0;
        let t = Instant::now();
        let mut expected = None;
        if sealed {
            let f = File::open(&log)?;
            let mut last = None;
            let r = recover_mode(
                false,
                |_, data| {
                    last = Some(if packed {
                        [unpack427(data, b)?.as_slice(), &data[data.len() - 40..]].concat()
                    } else {
                        data.to_vec()
                    });
                    Ok(())
                },
                &f,
                &k,
            )?;
            if r.incomplete != 0 || r.state.seq != (N / b) as u64 {
                return Err(bad());
            }
            replayed = r.replayed;
            let cut = if let Some(data) = last {
                read_cut(&data, N as u64)?
            } else {
                if u(&r.state.suffix) != N as u64 {
                    return Err(bad());
                }
                r.state.suffix[8..].try_into().unwrap()
            };
            expected = Some(format!("{N}:{}", sha256::hex(&cut)));
            source_ns = t.elapsed().as_nanos();
        }
        let reopen;
        if newer {
            // Explicit full audit outside the through-close timer. No plaintext body lookup for single.
            if sealed {
                let file = File::open(&log)?;
                let mut index = 0usize;
                let mut prev = [0; 32];
                let audited = replay_scan(
                    false,
                    |scope, payload| {
                        if index >= N / b || scope != (index % 128) as u64 {
                            return Err(bad());
                        }
                        let raw = unpack427(payload, b)?;
                        if raw != rows[index * b..(index + 1) * b].as_flattened() {
                            return Err(bad());
                        }
                        prev =
                            PreparedPut::fresh_cut(&fast_docs(scope, &raw)?, (index * b) as u64, prev).map_err(err)?;
                        if payload[payload.len() - 32..] != prev
                            || u(&payload[payload.len() - 40..]) != ((index + 1) * b) as u64
                        {
                            return Err(bad());
                        }
                        index += 1;
                        Ok(())
                    },
                    &file,
                    &k,
                    State::empty(),
                    false,
                )?;
                if audited.incomplete != 0
                    || index != N / b
                    || chain != prev
                    || expected.as_deref() != Some(&format!("{N}:{}", sha256::hex(&prev)))
                {
                    return Err(bad());
                }
            }
            let cut = format!("{N}:{}", sha256::hex(&ends.last().unwrap().2));
            let keys = (0..128)
                .map(|j| {
                    (
                        format!("{:08}", j * b),
                        format!("lab/c{j}"),
                        (j * b) as i64,
                        sha256::hex(&sha256::digest(&rows[j * b])),
                    )
                })
                .collect::<Vec<_>>();
            let check = dostoevsky_memory::index::segments::delta::BufferedLive::check428;
            check(&path, &ctx, &cut, &keys).map_err(err)?;
            if check(&path, &ctx, "wrong", &[]).is_ok() {
                return Err(bad());
            }
            reopen = t.elapsed().as_nanos();
            for n in trace {
                print!("{n} ")
            }
            println!();
        } else {
            let w = SegmentWriter::open(&path, &ctx).map_err(err)?;
            let live = w.drain_delta(&ctx).map_err(err)?;
            reopen = t.elapsed().as_nanos();
            for i in 0..128 {
                let term = format!("{:08}", i * b);
                let prefix = format!("lab/c{i}");
                let a = w.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
                let l = live.search(&ctx, &[&term], &prefix, 1).map_err(err)?;
                if a.snapshot != l.snapshot
                    || expected.as_ref().is_some_and(|e| e != &a.snapshot)
                    || a.results.len() != 1
                    || a.results != l.results
                    || w.fetch_checked(&a, &ctx).map_err(err)?[0] != rows[i * b]
                {
                    return Err(bad());
                }
            }
        }
        if profile {
            let pub_end = ends.last().unwrap().0;
            let size = if sealed { fs::metadata(&log)?.len() } else { 0 };
            println!(
                "{} {} {} {size}",
                (joined - pub_end).as_nanos(),
                (drained - joined).as_nanos(),
                (flushed - drained).as_nanos()
            );
        }
        println!(
            "{} {total} {source_ns} {reopen} {replayed}",
            ends.last().unwrap().0.duration_since(start).as_nanos()
        );
        for (
            i,
            (
                ((t, p, x, h), (end, count, observed)),
                [wait, send, core, n, sync, apply, tokens, hints, add, checks, meta, masks, extend, catalogue],
            ),
        ) in starts.into_iter().zip(ends).zip(stages).enumerate()
        {
            if count != ((i + 1) * b) as u64 || (sealed && observed != h) {
                return Err(bad());
            }
            if newer {
                print!("{checks} {meta} {masks} {extend} {catalogue} ")
            }
            if profile {
                print!("{tokens} {hints} {add} ")
            }
            println!(
                "{} {p} {x} {wait} {send} {core} {n} {sync} {apply}",
                end.duration_since(t).as_nanos()
            )
        }
        Ok(())
    })();
    dostoevsky_core::goos::remove_all(&root)?;
    result
}

#[cfg(feature = "codec-probe")]
#[test]
fn derived_content_matches_checked_path() -> R<()> {
    let rows = grouped::generate(256);
    let data = rows.as_flattened();
    let base = docs(17, data)?;
    let once = fast_docs(17, data)?;
    let expected = PreparedPut::fresh_cut(&base, 0, [0; 32]).map_err(err)?;
    assert_eq!(PreparedPut::fresh_cut(&once, 0, [0; 32]).map_err(err)?, expected);
    assert!(PreparedPut::from_content("broken", data, 1, "doc").is_err());
    assert!(PreparedPut::from_content("lab/c17/test", data, 0, "doc").is_err());
    assert!(PreparedPut::from_content("lab/c17/test", data, 1, "../doc").is_err());
    assert!(PreparedPut::fresh_cut(&once, u64::MAX, [0; 32]).is_err());
    Ok(())
}

#[cfg(feature = "codec-probe")]
#[test]
fn receipt_survives_before_projection_and_detects_damage() -> R<()> {
    let rows = grouped::generate(256);
    let k = random()?;
    let f = scratch()?;
    let mut state = initialize(&f, &k)?;
    let mut body = rows.as_flattened().to_vec();
    let expected = PreparedPut::fresh_cut(&fast_docs(1, &body)?, 0, [0; 32]).map_err(err)?;
    body.extend(256u64.to_be_bytes());
    body.extend(expected);
    append(&f, &k, &mut state, 1, 0, &body)?;
    let mut recovered = None;
    recover_mode(
        false,
        |scope, bytes| {
            assert_eq!(scope, 1);
            recovered = Some(read_cut(bytes, 256)?);
            assert!(read_cut(bytes, 255).is_err());
            Ok(())
        },
        &f,
        &k,
    )?;
    assert_eq!(recovered, Some(expected));
    let pos = state.end - 80;
    let original = read(&f, pos, 1)?;
    f.write_all_at(&[original[0] ^ 1], pos)?;
    assert!(recover(&f, &k).is_err());
    Ok(())
}

#[cfg(feature = "codec-probe")]
fn pack427(data: &[u8]) -> Vec<u8> {
    let mut out = b"LZ427".to_vec();
    out.extend(lz4_flex::block::compress(data));
    out
}
#[cfg(feature = "codec-probe")]
fn unpack427(data: &[u8], batch: usize) -> R<Vec<u8>> {
    if !matches!(batch, 256 | 512 | 1024) || data.len() <= 45 || !data.starts_with(b"LZ427") {
        return Err(bad());
    }
    let raw = lz4_flex::block::decompress(&data[5..data.len() - 40], batch * 200).map_err(err)?;
    if raw.len() != batch * 200 {
        return Err(bad());
    }
    Ok(raw)
}
#[cfg(all(test, feature = "codec-probe"))]
#[test]
fn packed427_lengths() -> R<()> {
    for b in [256, 512, 1024] {
        let rows = grouped::generate(b);
        let mut data = pack427(rows.as_flattened());
        data.extend([0; 40]);
        assert_eq!(unpack427(&data, b)?, rows.as_flattened());
        assert!(unpack427(&data, b / 2).is_err());
        data[0] = 0;
        assert!(unpack427(&data, b).is_err());
    }
    Ok(())
}

#[cfg(all(test, feature = "codec-probe"))]
#[test]
fn external428_cut_and_body_binding() -> R<()> {
    use dostoevsky_memory::index::segments::delta::BufferedLive;
    let dir = std::env::temp_dir().join(format!("external428-{:x}", u(&random::<8>()?)));
    fs::create_dir(&dir)?;
    let result = (|| {
        let ctx = Context::background();
        let path = dir.join("view");
        let writer = SegmentWriter::open(&path, &ctx)
            .map_err(err)?
            .into_managed_live(&ctx)
            .map_err(err)?
            .with_semantic_edits()
            .map_err(err)?
            .with_background_keys()
            .map_err(err)?;
        let rows = grouped::generate(256);
        let items = fast_docs(0, rows.as_flattened())?;
        let chain = PreparedPut::fresh_cut(&items, 0, [0; 32]).map_err(err)?;
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(dir.join("source"))?;
        let key = random()?;
        let mut state = initialize(&file, &key)?;
        let mut frame = pack427(rows.as_flattened());
        frame.extend(256u64.to_be_bytes());
        frame.extend(chain);
        append(&file, &key, &mut state, 0, 0, &frame)?;
        let mut seen = false;
        writer
            .measure428(
                &ctx,
                std::iter::once(items),
                |n, h| {
                    assert_eq!((n, h), (256, chain));
                    seen = true;
                },
                |v| assert_eq!(&v[2..5], &[0, 0, 0]),
                true,
                false,
            )
            .map_err(err)?;
        assert!(seen);
        let cut = format!("256:{}", sha256::hex(&chain));
        let mut q = [(
            "00000000".to_owned(),
            "lab/c0".to_owned(),
            0,
            sha256::hex(&sha256::digest(&rows[0])),
        )];
        BufferedLive::check428(&path, &ctx, &cut, &q).map_err(err)?;
        assert!(BufferedLive::check428(&path, &ctx, "wrong", &q).is_err());
        q[0].3.clear();
        assert!(BufferedLive::check428(&path, &ctx, &cut, &q).is_err());
        Ok(())
    })();
    dostoevsky_core::goos::remove_all(&dir)?;
    result
}
#[cfg(feature = "codec-probe")]
pub(in super::super) use next429::{run4211, run429};
#[cfg(feature = "codec-probe")]
mod next429 {
    use super::*;
    use dostoevsky_memory::index::segments::delta::BufferedLive;
    const N: usize = 135168;
    #[derive(Clone)]
    struct Anchor {
        seq: u64,
        start: u64,
        end: u64,
        prev: Key,
        head: Key,
    }
    struct Pending {
        docs: Vec<PreparedPut>,
        frame: Vec<u8>,
        after: State,
        anchor: Anchor,
        chain: Key,
        prep: u64,
        seal: u64,
    }
    // This lab namespace has exactly one immutable input at each dense item number.
    // Reject gaps, aliases and stale IDs before creating a frame.
    fn validate_ids(data: &[[u8; 200]], at: usize) -> R<()> {
        for (j, r) in data.iter().enumerate() {
            let mut n = 0usize;
            for c in &r[5..13] {
                if !c.is_ascii_digit() {
                    return Err(bad());
                }
                n = n * 10 + usize::from(*c - b'0');
            }
            if &r[..5] != b"item=" || n != at + j {
                return Err(bad());
            }
        }
        Ok(())
    }
    fn build(rows: &[[u8; 200]], state: &mut State, chain: &mut Key, key: &Key, reuse: bool) -> R<Pending> {
        build_mode(rows, state, chain, key, reuse, false)
    }
    fn build_mode(
        rows: &[[u8; 200]],
        state: &mut State,
        chain: &mut Key,
        key: &Key,
        reuse: bool,
        wave: bool,
    ) -> R<Pending> {
        let t = Instant::now();
        let g = state.seq;
        let first = g as usize * rows.len();
        validate_ids(rows, first)?;
        let scope = if wave {
            (g % (N / rows.len()) as u64) % 128
        } else {
            g % 128
        };
        let id = ((g / W as u64) << 32) | g;
        let data = rows.as_flattened();
        let mut docs = if wave {
            wave_docs(scope, data, first)?
        } else {
            fast_docs(scope, data)?
        };
        let prep = t.elapsed().as_nanos() as u64;
        let t = Instant::now();
        let next = if reuse {
            PreparedPut::bind429(&mut docs, first as u64, *chain)
        } else {
            PreparedPut::fresh_cut(&docs, first as u64, *chain)
        }
        .map_err(err)?;
        let mut payload = pack427(data);
        payload.extend(((first + rows.len()) as u64).to_be_bytes());
        payload.extend(next);
        let frame = frame_mode(false, key, state, scope, id, &payload)?;
        let anchor = Anchor {
            seq: g,
            start: state.end,
            end: state.end + frame.len() as u64,
            prev: state.head,
            head: hash(&frame),
        };
        state.suffix = suffix(&payload);
        state.accept(
            Receipt {
                scope,
                id,
                seq: g + 1,
                digest: hash(&payload),
            },
            frame.len(),
            anchor.head,
        );
        *chain = next;
        Ok(Pending {
            docs,
            frame,
            after: state.clone(),
            anchor,
            chain: next,
            prep,
            seal: t.elapsed().as_nanos() as u64,
        })
    }
    fn commit(file: &File, key: &Key, state: &mut State, p: &Pending) -> R<u64> {
        if (state.seq, state.end, state.head) != (p.anchor.seq, p.anchor.start, p.anchor.prev) {
            return Err(bad());
        }
        file.write_all_at(&p.frame, state.end)?;
        let tick = Instant::now();
        file.sync_data()?;
        let sync = tick.elapsed().as_nanos() as u64;
        if p.after.seq % W as u64 == 0 {
            checkpoint(file, key, &p.after)?
        }
        state.clone_from(&p.after);
        Ok(sync)
    }
    // Verify the entire enclosing group before returning any part of it.
    fn checked(file: &File, key: &Key, a: &Anchor, b: usize, offset: usize, scope: u64, expected: Key) -> R<Vec<u8>> {
        if offset / b != a.seq as usize {
            return Err(bad());
        }
        let mut state = State::empty();
        state.seq = a.seq;
        state.end = a.start;
        state.head = a.prev;
        let mut result = None;
        let r = scan_to(
            false,
            |s, data| {
                if s != scope || result.is_some() {
                    return Err(bad());
                }
                let raw = unpack427(data, b)?;
                let i = (offset % b) * 200;
                let body = &raw[i..i + 200];
                if u(&data[data.len() - 40..]) != (a.seq + 1) * b as u64 || sha256::digest(body) != expected {
                    return Err(bad());
                }
                result = Some(body.to_vec());
                Ok(())
            },
            file,
            key,
            state,
            true,
            a.end,
        )?;
        if r.replayed != 1 || r.incomplete != 0 || r.state.head != a.head {
            return Err(bad());
        }
        result.ok_or_else(bad)
    }
    // Only with an independent trusted durable cut. Never truncate a missing acknowledged group.
    #[cfg(test)]
    fn repair(file: &File, key: &Key, trusted: (u64, Key)) -> R<State> {
        let r = recover(file, key)?;
        if (r.state.seq, r.state.head) != trusted {
            return Err(bad());
        }
        if r.incomplete != 0 {
            file.set_len(r.state.end)?;
            file.sync_all()?;
        }
        Ok(r.state)
    }
    pub(in super::super::super) fn run429() -> R<()> {
        let args: Vec<_> = std::env::args().collect();
        if args.len() != 4 {
            return Err(bad());
        }
        let mode = args[2].as_str();
        let b: usize = args[3].parse().map_err(err)?;
        let next = args[1] == "profile4210";
        if next && !matches!(mode, "pipe" | "deep" | "paced" | "early" | "early4") {
            return Err(bad());
        }
        if !matches!(b, 256 | 512 | 1024) || (!next && !matches!(mode, "base" | "reuse" | "pipe" | "bounded")) {
            return Err(bad());
        }
        let plan = next.then_some((
            if matches!(mode, "deep" | "early4") { 4 } else { 2 },
            if matches!(mode, "early" | "early4") { 12288 } else { 0 },
        ));
        let overlap = next || matches!(mode, "pipe" | "bounded");
        let root = std::env::temp_dir().join(format!("lab429-{:x}", u(&random::<8>()?)));
        fs::create_dir(&root)?;
        let outcome = (|| {
            let ctx = Context::background();
            let path = root.join("views");
            let live = SegmentWriter::open(&path, &ctx)
                .map_err(err)?
                .into_managed_live(&ctx)
                .map_err(err)?
                .with_semantic_edits()
                .map_err(err)?
                .with_background_keys()
                .map_err(err)?;
            let key = random()?;
            let source = root.join("source");
            let file = OpenOptions::new()
                .create_new(true)
                .mode(0o600)
                .read(true)
                .write(true)
                .open(&source)?;
            let mut committed = initialize(&file, &key)?;
            File::open(&root)?.sync_all()?;
            let rows = grouped::generate(N);
            let mut anchors = Vec::with_capacity(N / b);
            let mut pacing = Vec::with_capacity(N / b);
            let mut starts = Vec::with_capacity(N / b);
            let mut ends = Vec::with_capacity(N / b);
            let mut report = Vec::with_capacity(N / b);
            let mut failure = None;
            let tick = Instant::now();
            let ([joined, drained, ready], rotation, maintenance, samples) = std::thread::scope(|scope| -> R<_> {
                let (tx, rx) = std::sync::mpsc::sync_channel::<R<Pending>>(0);
                let input = &rows;
                let producer = overlap.then(|| {
                    scope.spawn(move || {
                        let mut speculative = State::empty();
                        let mut link = [0; 32];
                        for slice in input.chunks_exact(b) {
                            let pending = build(slice, &mut speculative, &mut link, &key, true);
                            let stop = pending.is_err();
                            if tx.send(pending).is_err() || stop {
                                break;
                            }
                        }
                    })
                });
                let mut serial = State::empty();
                let mut link = [0; 32];
                let receive = &mut Some(rx);
                let batches = rows.chunks_exact(b).map_while(|chunk| {
                    let step = (|| -> R<_> {
                        let at = Instant::now();
                        let p = if overlap {
                            receive.as_mut().ok_or_else(bad)?.recv().map_err(err)??
                        } else {
                            build(chunk, &mut serial, &mut link, &key, mode != "base")?
                        };
                        let io = Instant::now();
                        let sync = commit(&file, &key, &mut committed, &p)?;
                        let cost = io.elapsed();
                        let mut delay = 0;
                        if mode == "paced" {
                            let target = std::time::Duration::from_nanos(6250 * b as u64);
                            if cost < target {
                                let clock = Instant::now();
                                std::thread::sleep(target - cost);
                                delay = clock.elapsed().as_nanos();
                            }
                        }
                        pacing.push(delay);
                        starts.push((
                            at,
                            p.prep,
                            p.seal,
                            io.duration_since(at).as_nanos(),
                            cost.as_nanos(),
                            sync,
                            p.chain,
                        ));
                        anchors.push(p.anchor);
                        Ok(p.docs)
                    })();
                    match step {
                        Ok(d) => Some(d),
                        Err(e) => {
                            failure = Some(e);
                            None
                        }
                    }
                });
                let out = live.measure4210(
                    &ctx,
                    batches,
                    |n, h| ends.push((Instant::now(), n, h)),
                    |s| report.push(s),
                    true,
                    false,
                    mode == "bounded",
                    plan,
                );
                drop(receive.take());
                if let Some(j) = producer {
                    j.join().map_err(|_| bad())?;
                }
                out.map_err(err)
            })?;
            if let Some(e) = failure {
                return Err(e);
            }
            drop(file);
            let total = tick.elapsed().as_nanos();
            if starts.len() != N / b || ends.len() != N / b || report.len() != N / b {
                return Err(bad());
            }
            let publish = ends.last().unwrap().0;
            let t = Instant::now();
            let file = File::open(&source)?;
            let recovered = recover(&file, &key)?;
            if recovered.incomplete != 0
                || recovered.state.head != committed.head
                || recovered.state.seq != committed.seq
            {
                return Err(bad());
            }
            let mut link = [0; 32];
            let mut g = 0;
            let audit = replay_scan(
                false,
                |s, payload| {
                    if g >= N / b || s != (g % 128) as u64 {
                        return Err(bad());
                    }
                    let raw = unpack427(payload, b)?;
                    if raw != rows[g * b..(g + 1) * b].as_flattened() {
                        return Err(bad());
                    }
                    link = PreparedPut::fresh_cut(&fast_docs(s, &raw)?, (g * b) as u64, link).map_err(err)?;
                    g += 1;
                    if u(&payload[payload.len() - 40..]) != (g * b) as u64 || link != payload[payload.len() - 32..] {
                        return Err(bad());
                    }
                    Ok(())
                },
                &file,
                &key,
                State::empty(),
                false,
            )?;
            if g != N / b || audit.incomplete != 0 || audit.state.head != committed.head {
                return Err(bad());
            }
            let cut = format!("{N}:{}", sha256::hex(&link));
            let mut keys = Vec::new();
            let fetch = Instant::now();
            for j in 0..128 {
                let group = j + 128 * ((g - 1 - j) / 128);
                let off = group * b + (37 * j) % b;
                let digest = sha256::digest(&rows[off]);
                if checked(&file, &key, &anchors[group], b, off, j as u64, digest)? != rows[off] {
                    return Err(bad());
                }
                keys.push((
                    format!("{off:08}"),
                    format!("lab/c{j}"),
                    off as i64,
                    sha256::hex(&digest),
                ));
            }
            let fetch_ns = fetch.elapsed().as_nanos();
            BufferedLive::check428(&path, &ctx, &cut, &keys).map_err(err)?;
            let audit_ns = t.elapsed().as_nanos();
            println!(
                "{} {} {} {} {} {total} {audit_ns} {fetch_ns} {}",
                (publish - tick).as_nanos(),
                (joined - publish).as_nanos(),
                (drained - joined).as_nanos(),
                (ready - drained).as_nanos(),
                (ready - tick).as_nanos(),
                file.metadata()?.len()
            );
            for x in rotation {
                print!("{x} ")
            }
            println!();
            for x in maintenance {
                print!("{x} ")
            }
            println!();
            for (j, (((at, prep, seal, obtain, io, sync, chain), (end, n, h)), v)) in
                starts.into_iter().zip(ends).zip(report).enumerate()
            {
                if h != chain || n != ((j + 1) * b) as u64 || v[2..5] != [0; 3] {
                    return Err(bad());
                }
                if next {
                    let [cut, idle, busy, freezes, early] = samples[j];
                    if cut != n {
                        return Err(bad());
                    }
                    print!("{} {idle} {busy} {freezes} {early} ", pacing[j]);
                }
                println!(
                    "{} {prep} {seal} {obtain} {io} {sync} {} {} {}",
                    (end - at).as_nanos(),
                    v[0],
                    v[1],
                    v[5]
                );
            }
            Ok(())
        })();
        dostoevsky_core::goos::remove_all(&root)?;
        outcome
    }
    fn wave_docs(scope: u64, data: &[u8], first: usize) -> R<Vec<PreparedPut>> {
        data.chunks_exact(200)
            .enumerate()
            .map(|(j, row)| {
                let n = first + j;
                PreparedPut::from_content(&format!("lab/c{scope}/d{:08}", n % N), row, (n / N + 1) as u64, "doc")
                    .map_err(err)
            })
            .collect()
    }
    pub(in super::super::super) fn run4211() -> R<()> {
        let a: Vec<_> = std::env::args().collect();
        if matches!(
            a[1].as_str(),
            "profile4214" | "profile4215" | "profile4216" | "profile4217" | "profile4218" | "profile4219"
        ) {
            if a.len() != 6
                || a[2] != "early4"
                || !(a[3] == "512" || a[1] == "profile4219" && a[3] == "1024")
                || a[4] != "settled"
            {
                return Err(bad());
            }
            return waves(
                a[3].parse().map_err(err)?,
                4,
                12288,
                true,
                if matches!(
                    a[5].as_str(),
                    "long"
                        | "purge"
                        | "base15"
                        | "decay15"
                        | "d250"
                        | "d500"
                        | "d1000"
                        | "cap15"
                        | "cap20"
                        | "fast17"
                        | "read2"
                ) {
                    24
                } else {
                    8
                },
            );
        }
        if a[1] == "profile4213" {
            if a.len() != 6 || a[2] != "early4" || a[3] != "512" || !matches!(a[4].as_str(), "carry" | "settled") {
                return Err(bad());
            }
            return waves(a[3].parse().map_err(err)?, 4, 12288, a[4] == "settled", 8);
        }
        let new = a[1] == "profile4212";
        if new {
            if a.len() != 6 || a[2] != "early4" || a[3] != "512" {
                return Err(bad());
            }
            dostoevsky_memory::index::segments::delta::WaveLab::profile4212(match a[5].as_str() {
                "arena" => true,
                "base" => false,
                _ => return Err(bad()),
            });
        } else if a.len() != 5 {
            return Err(bad());
        }
        let b: usize = a[3].parse().map_err(err)?;
        let (slots, rot) = match a[2].as_str() {
            "pipe" => (2, 0),
            "deep" => (4, 0),
            "early" => (2, 12288),
            "early4" => (4, 12288),
            _ => return Err(bad()),
        };
        let settle = match a[4].as_str() {
            "settled" => true,
            "carry" => false,
            _ => return Err(bad()),
        };
        if !matches!(b, 512 | 1024) {
            return Err(bad());
        }
        waves(b, slots, rot, settle, if new { 8 } else { 4 })
    }
    // Fixed-key lab only. Sample logical file lengths after the ordinary drain.
    fn due17(arm: &str, bytes: usize, seed: usize) -> bool {
        let n = match arm {
            "cap15" => 3,
            "cap20" | "read2" => 4,
            _ => return false,
        };
        seed > 0 && 2 * bytes as u128 > n * seed as u128
    }
    fn faults17() -> Option<usize> {
        let line = std::fs::read_to_string("/proc/self/stat").ok()?;
        line.rsplit_once(')')?.1.split_whitespace().nth(7)?.parse().ok()
    }
    #[test]
    fn thresholds17() {
        assert!(!due17("cap15", 150, 100));
        assert!(due17("cap15", 151, 100));
        assert!(!due17("cap20", 200, 100));
        assert!(due17("read2", 201, 100));
        assert!(!due17("fast17", usize::MAX, 100));
    }
    fn waves(b: usize, slots: usize, rot: usize, settle: bool, count: usize) -> R<()> {
        use dostoevsky_memory::index::segments::delta::WaveLab;
        let dir = std::env::temp_dir().join(format!("wave4211-{:x}", u(&random::<8>()?)));
        fs::create_dir(&dir)?;
        let outcome = (|| {
            let ctx = Context::background();
            let path = dir.join("views");
            let mut live = WaveLab::new(&path, &ctx).map_err(err)?;
            let v15 = std::env::args().nth(1).as_deref() == Some("profile4215");
            let v18 = std::env::args().nth(1).as_deref() == Some("profile4219")
                || std::env::args().nth(1).as_deref() == Some("profile4218");
            let v17 = v18 || std::env::args().nth(1).as_deref() == Some("profile4217");
            let variant = std::env::args().nth(5).unwrap_or_default();
            let mut seed = 0usize;
            let v16 = v17 || std::env::args().nth(1).as_deref() == Some("profile4216");
            let v14 = v16 || v15 || std::env::args().nth(1).as_deref() == Some("profile4214");
            let purge = v14 && std::env::args().nth(5).as_deref() == Some("purge");
            let v13 = v14 || std::env::args().nth(1).as_deref() == Some("profile4213");
            if v13 {
                live.configure4213(&std::env::args().nth(5).ok_or_else(bad)?)
                    .map_err(err)?;
            }
            let key = random()?;
            let source = dir.join("wal");
            let file = OpenOptions::new()
                .create_new(true)
                .mode(0o600)
                .read(true)
                .write(true)
                .open(&source)?;
            let mut state = initialize(&file, &key)?;
            File::open(&dir)?.sync_all()?;
            let mut rows = grouped::generate(N);
            let mut link = [0; 32];
            let groups = N / b;
            let mut anchors = Vec::new();
            fn visit(dir: &std::path::Path, bytes: &mut [usize; 2]) -> std::io::Result<()> {
                for e in dostoevsky_core::goos::read_dir(dir).map_err(std::io::Error::from)? {
                    let p = dir.join(&e.name);
                    if p.is_dir() {
                        visit(&p, bytes)?;
                        continue;
                    }
                    let n = e.name.to_string_lossy();
                    let hist = n.ends_with(".run") || n == "MANIFEST" || n.starts_with("live-") && n.ends_with(".bin");
                    bytes[usize::from(hist)] += fs::metadata(&p)?.len() as usize;
                }
                Ok(())
            }
            let mut reports = Vec::new();
            for wave in 0..count {
                let first = wave * N;
                for (j, r) in rows.iter_mut().enumerate() {
                    r[5..13].copy_from_slice(format!("{:08}", first + j).as_bytes());
                }
                let mut cuts = Vec::new();
                let mut times = Vec::new();
                let mut slots_report = Vec::new();
                let mut error = None;
                let base = state.clone();
                let initial = link;
                let fault_start = v17.then(faults17).flatten();
                let tick = Instant::now();
                let (info, samples, detail) = std::thread::scope(|scope| -> R<_> {
                    let (tx, rx) = std::sync::mpsc::sync_channel::<R<Pending>>(0);
                    let data = &rows;
                    let producer = scope.spawn(move || {
                        let mut model = base;
                        let mut chain = initial;
                        for chunk in data.chunks_exact(b) {
                            let p = build_mode(chunk, &mut model, &mut chain, &key, true, true);
                            let stop = p.is_err();
                            if tx.send(p).is_err() || stop {
                                break;
                            }
                        }
                    });
                    let receiver = &mut Some(rx);
                    let batches = (0..groups).map_while(|_| {
                        let step = (|| -> R<_> {
                            let at = Instant::now();
                            let p = receiver.as_mut().ok_or_else(bad)?.recv().map_err(err)??;
                            let io = Instant::now();
                            let sync = commit(&file, &key, &mut state, &p)?;
                            times.push((
                                p.chain,
                                [
                                    p.prep,
                                    p.seal,
                                    (io - at).as_nanos() as u64,
                                    io.elapsed().as_nanos() as u64,
                                    sync,
                                ],
                            ));
                            anchors.push(p.anchor);
                            Ok(p.docs)
                        })();
                        match step {
                            Ok(v) => Some(v),
                            Err(e) => {
                                error = Some(e);
                                None
                            }
                        }
                    });
                    let res = live.wave(
                        &ctx,
                        batches,
                        |n, h| cuts.push((n, h)),
                        |s| slots_report.push(s),
                        slots,
                        rot,
                        settle || wave + 1 == count,
                    );
                    drop(receiver.take());
                    producer.join().map_err(|_| bad())?;
                    res.map_err(err)
                })?;
                let before14 = live.quantities();
                let mut pre = [0usize; 2];
                let mut launched = false;
                let sweep = if v17 {
                    let t = Instant::now();
                    {
                        let _pin = if v18 {
                            Some(live.census_pin18().map_err(err)?)
                        } else {
                            None
                        };
                        visit(&path, &mut pre).map_err(|e| io::Error::other(format!("pre-launch census: {e}")))?;
                    }
                    if wave == 0 {
                        seed = pre[0];
                    }
                    let last = wave + 1 == count;
                    if last || due17(&variant, pre[0], seed) {
                        live.background15(last).map_err(err)?;
                        launched = true;
                    }
                    t.elapsed().as_nanos() as u64
                } else if v15 && (wave + 1) % 8 == 0 {
                    let t = Instant::now();
                    live.background15(wave + 1 == count).map_err(err)?;
                    t.elapsed().as_nanos() as u64
                } else if purge && (wave + 1) % 8 == 0 {
                    let t = Instant::now();
                    live.sweep14().map_err(err)?;
                    t.elapsed().as_nanos() as u64
                } else {
                    0
                };
                let total = tick.elapsed().as_nanos();
                if let Some(e) = error {
                    return Err(e);
                }
                if [cuts.len(), times.len(), slots_report.len(), samples.len(), detail.len()]
                    .iter()
                    .any(|&n| n != groups)
                {
                    return Err(bad());
                }
                let mut lines = Vec::new();
                for j in 0..groups {
                    let (n, h) = cuts[j];
                    if n as usize != first + (j + 1) * b || h != times[j].0 || samples[j][0] != n {
                        return Err(bad());
                    }
                    link = h;
                    let s = slots_report[j];
                    lines.push((times[j].1, [s[0], s[1], s[5]], samples[j], detail[j]));
                }
                let peak = dostoevsky_memory::provenance::peak_bytes()?;
                let mut mem = Vec::new();
                if v13 {
                    mem.extend(live.charges4213());
                    if v14 {
                        let after = live.quantities();
                        let mut disk = [0usize; 2];
                        if v18 && wave + 1 < count {
                            disk = pre;
                        } else {
                            let _pin = if v18 {
                                Some(live.census_pin18().map_err(err)?)
                            } else {
                                None
                            };
                            visit(&path, &mut disk).map_err(|e| io::Error::other(format!("settled census: {e}")))?;
                        }
                        mem.extend([
                            before14[0] as usize,
                            before14[1] as usize,
                            after[0] as usize,
                            after[1] as usize,
                            sweep as usize,
                            disk[0],
                            disk[1],
                            file.metadata()?.len() as usize,
                            live.charges4213()[1],
                        ]);
                        mem.push(live.run_count14());
                        if v16 {
                            mem.push(live.fused16() as usize);
                        }
                        if v17 {
                            mem.extend([
                                pre[0],
                                launched as usize,
                                fault_start.and_then(|n| faults17()?.checked_sub(n)).unwrap_or(0),
                            ]);
                        }
                    }
                    #[cfg(feature = "lab-heap")]
                    mem.extend(dostoevsky_memory::heap4213::sample());
                }
                reports.push((total, info, lines, peak, mem));
            }
            drop(live);
            drop(file);
            let t = Instant::now();
            let file = File::open(&source)?;
            let recovered = recover(&file, &key)?;
            if recovered.incomplete != 0 || recovered.state.head != state.head || recovered.state.seq != state.seq {
                return Err(bad());
            }
            let mut independent = [0; 32];
            let mut g = 0;
            let replay = replay_scan(
                false,
                |s, payload| {
                    if g >= groups * count || s != ((g % groups) % 128) as u64 {
                        return Err(bad());
                    }
                    let raw = unpack427(payload, b)?;
                    for (j, row) in raw.chunks_exact(200).enumerate() {
                        let mut original = rows[(g * b + j) % N];
                        original[5..13].copy_from_slice(format!("{:08}", g * b + j).as_bytes());
                        if original != row {
                            return Err(bad());
                        }
                    }
                    independent = PreparedPut::fresh_cut(&wave_docs(s, &raw, g * b)?, (g * b) as u64, independent)
                        .map_err(err)?;
                    g += 1;
                    if u(&payload[payload.len() - 40..]) != (g * b) as u64
                        || independent != payload[payload.len() - 32..]
                    {
                        return Err(bad());
                    }
                    Ok(())
                },
                &file,
                &key,
                State::empty(),
                false,
            )?;
            if g != groups * count || replay.incomplete != 0 || replay.state.head != state.head || link != independent {
                return Err(bad());
            }
            let mut keys = vec![];
            let mut old = vec![];
            for j in 0..128 {
                let local = j * b + (37 * j) % b;
                let off = local + (count - 1) * N;
                let digest = sha256::digest(&rows[local]);
                if checked(&file, &key, &anchors[off / b], b, off, j as u64, digest)? != rows[local] {
                    return Err(bad());
                }
                keys.push((
                    format!("{off:08}"),
                    format!("lab/c{j}"),
                    off as i64,
                    sha256::hex(&digest),
                ));
                for w in 0..count - 1 {
                    old.push((format!("{:08}", w * N + local), format!("lab/c{j}")));
                }
            }
            let cut = format!("{}:{}", count * N, sha256::hex(&link));
            let query = Instant::now();
            BufferedLive::check428(&path, &ctx, &cut, &keys).map_err(err)?;
            let latest = query.elapsed().as_nanos();
            let query = Instant::now();
            WaveLab::check(&path, &ctx, &cut, &old).map_err(err)?;
            println!(
                "{} {latest} {} {}",
                t.elapsed().as_nanos(),
                query.elapsed().as_nanos(),
                file.metadata()?.len()
            );
            for (total, info, lines, peak, mem) in reports {
                print!("{total}");
                if count >= 8 {
                    print!(" {peak}")
                }
                for n in mem {
                    print!(" {n}")
                }
                for n in info {
                    print!(" {n}")
                }
                println!();
                for (a, b, c, d) in lines {
                    for n in a
                        .into_iter()
                        .chain(b)
                        .chain(c)
                        .chain(d.into_iter().take(if count >= 8 { 12 } else { 6 }))
                    {
                        print!("{n} ")
                    }
                    println!();
                }
            }
            Ok(())
        })();
        dostoevsky_core::goos::remove_all(&dir)?;
        outcome
    }
    #[cfg(test)]
    #[test]
    fn retry_tail_and_body429() -> R<()> {
        let root = std::env::temp_dir().join(format!("retry-{:x}", u(&random::<8>()?)));
        let file = OpenOptions::new().create_new(true).read(true).write(true).open(&root)?;
        fs::remove_file(root)?;
        let key = random()?;
        let mut state = initialize(&file, &key)?;
        let mut model = state.clone();
        let mut chain = [0; 32];
        let rows = grouped::generate(512);
        let first = build(&rows[..256], &mut model, &mut chain, &key, true)?;
        assert_eq!(PreparedPut::fresh_cut(&first.docs, 0, [0; 32]).map_err(err)?, chain);
        commit(&file, &key, &mut state, &first)?;
        assert!(commit(&file, &key, &mut state, &first).is_err());
        assert!(build(&rows[..256], &mut model, &mut chain, &key, true).is_err());
        let d = sha256::digest(&rows[25]);
        assert_eq!(checked(&file, &key, &first.anchor, 256, 25, 0, d)?, rows[25]);
        assert!(checked(&file, &key, &first.anchor, 256, 25, 1, d).is_err());
        assert!(checked(&file, &key, &first.anchor, 256, 25, 0, [0; 32]).is_err());
        let second = build(&rows[256..], &mut model, &mut chain, &key, true)?;
        file.write_all_at(&second.frame[..100], state.end)?;
        assert!(repair(&file, &key, (model.seq, model.head)).is_err());
        assert_eq!(file.metadata()?.len(), state.end + 100);
        let mut repaired = repair(&file, &key, (state.seq, state.head))?;
        assert_eq!(file.metadata()?.len(), state.end);
        commit(&file, &key, &mut repaired, &second)?;
        let n = file.metadata()?.len();
        file.write_all_at(&[second.frame[99] ^ 1], state.end + 99)?;
        assert!(repair(&file, &key, (repaired.seq, repaired.head)).is_err());
        assert_eq!(file.metadata()?.len(), n);
        Ok(())
    }
}

#[cfg(all(test, feature = "codec-probe"))]
#[test]
fn early4210_preserves_cut() -> R<()> {
    use dostoevsky_memory::index::segments::delta::BufferedLive;
    let ctx = Context::background();
    let path = std::env::temp_dir().join(format!("rotation-{:x}", u(&random::<8>()?)));
    fs::create_dir(&path)?;
    let outcome = (|| {
        let writer = SegmentWriter::open(&path, &ctx)
            .map_err(err)?
            .into_managed_live(&ctx)
            .map_err(err)?
            .with_semantic_edits()
            .map_err(err)?
            .with_background_keys()
            .map_err(err)?;
        let rows = grouped::generate(13 * 1024);
        let mut batches = vec![];
        let mut expected = vec![];
        let mut chain = [0; 32];
        for (k, group) in rows.chunks_exact(1024).enumerate() {
            let docs = fast_docs(k as u64, group.as_flattened())?;
            chain = PreparedPut::fresh_cut(&docs, (k * 1024) as u64, chain).map_err(err)?;
            expected.push((((k + 1) * 1024) as u64, chain));
            batches.push(docs);
        }
        let mut seen = vec![];
        let (_, _, _, timings) = writer
            .measure4210(
                &ctx,
                batches.into_iter(),
                |n, h| seen.push((n, h)),
                |_| {},
                true,
                false,
                false,
                Some((4, 12288)),
            )
            .map_err(err)?;
        assert_eq!(seen, expected);
        assert_eq!(timings.len(), 13);
        assert_eq!(timings[12][3], 1);
        let q = [0usize, 12287, 12288, 13311].map(|j| {
            (
                format!("{j:08}"),
                format!("lab/c{}", j / 1024),
                j as i64,
                sha256::hex(&sha256::digest(&rows[j])),
            )
        });
        BufferedLive::check428(&path, &ctx, &format!("13312:{}", sha256::hex(&chain)), &q).map_err(err)
    })();
    dostoevsky_core::goos::remove_all(&path)?;
    outcome
}

#[cfg(all(test, feature = "codec-probe"))]
#[test]
fn carried_replacement4211() -> R<()> {
    use dostoevsky_memory::index::segments::delta::{BufferedLive, WaveLab};
    let path = std::env::temp_dir().join(format!("carry-{:x}", u(&random::<8>()?)));
    fs::create_dir(&path)?;
    let outcome = (|| {
        let ctx = Context::background();
        let mut lab = WaveLab::new(&path, &ctx).map_err(err)?;
        let rows = grouped::generate(2);
        let mut chain = [0; 32];
        for (j, row) in rows.iter().enumerate() {
            let doc = PreparedPut::from_content("lab/c0/d00000000", row, j as u64 + 1, "doc").map_err(err)?;
            let docs = vec![doc];
            chain = PreparedPut::fresh_cut(&docs, j as u64, chain).map_err(err)?;
            let (info, traces, stages) = lab
                .wave(
                    &ctx,
                    std::iter::once(docs),
                    |n, h| assert_eq!((n, h), (j as u64 + 1, chain)),
                    |_| {},
                    4,
                    12288,
                    j == 1,
                )
                .map_err(err)?;
            assert_eq!(info[8], if j == 0 { 0 } else { 2 });
            assert_eq!(traces[0][0], j as u64 + 1);
            assert!(stages[0][..6].iter().sum::<u64>() <= traces[0][2]);
        }
        drop(lab);
        let cut = format!("2:{}", sha256::hex(&chain));
        let q = [(
            "00000001".into(),
            "lab/c0".into(),
            1,
            sha256::hex(&sha256::digest(&rows[1])),
        )];
        BufferedLive::check428(&path, &ctx, &cut, &q).map_err(err)?;
        WaveLab::check(&path, &ctx, &cut, &[("00000000".into(), "lab/c0".into())]).map_err(err)
    })();
    dostoevsky_core::goos::remove_all(&path)?;
    outcome
}
