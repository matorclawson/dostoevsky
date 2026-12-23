//! Isolated release controls. Only fresh contiguous publications are accepted.
//! Deliberately do not expose an alternate durability contract to callers.
use super::super::super::tests::temp_store_dir;
use super::super::tests::put;
use super::*;
use std::cell::Cell;
use std::time::Duration;

// This switch is confined to the benchmark until its effect on both
// scattered and sequential workloads is measured on the target system.
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
pub(super) fn random_advice(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn posix_fadvise(fd: i32, offset: i64, len: i64, advice: i32) -> i32;
    }
    if std::env::var_os("PIPE_RANDOM_ADVICE").is_some() {
        // The descriptor is valid for the duration of this call.
        let result = unsafe { posix_fadvise(file.as_raw_fd(), 0, 0, 1) };
        if result != 0 {
            return Err(std::io::Error::from_raw_os_error(result));
        }
    }
    Ok(())
}

#[cfg(target_env = "gnu")]
fn allocator_report() {
    if std::env::var_os("PIPE_MALLOC_STATS").is_some() {
        unsafe extern "C" {
            fn malloc_stats();
        }
        eprintln!("malloc_stats_begin");
        // glibc reports allocator arena sizes to stderr. This is taken after
        // the timed wave and does not claim per-structure RSS attribution.
        unsafe { malloc_stats() };
        eprintln!("malloc_stats_end");
    }
}

#[cfg(target_env = "gnu")]
pub(super) fn trim_after_join() {
    if std::env::var_os("PIPE_TRIM").is_none() {
        return;
    }
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    let start = Instant::now();
    // glibc owns this global allocator. Keep this benchmark-only while we
    // measure its cost and account for retained views.
    let reclaimed = unsafe { malloc_trim(0) };
    TRIM_NS.fetch_add(start.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    TRIM_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    TRIM_RECLAIMED.fetch_add(u64::from(reclaimed != 0), std::sync::atomic::Ordering::Relaxed);
}
#[cfg(target_env = "gnu")]
pub(super) static TRIM_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_env = "gnu")]
pub(super) static TRIM_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_env = "gnu")]
pub(super) static TRIM_RECLAIMED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
thread_local! {static LOOKUPS:Cell<(u64,u64)>=const{Cell::new((0,0))};}
pub(super) static DEFER_LEVELS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(super) fn dictionary_probe(bypass: bool) {
    LOOKUPS.with(|s| {
        let (all, miss) = s.get();
        s.set((all + 1, miss + u64::from(bypass)))
    });
}
pub(super) fn probes() -> (u64, u64) {
    LOOKUPS.with(Cell::get)
}
thread_local! {pub(super) static COST:Cell<[u64;10]>=const{Cell::new([0;10])};}
thread_local! {pub(super) static DETAIL:Cell<[u64;8]>=const{Cell::new([0;8])};}
#[cfg(not(feature = "no-fold-trace"))]
pub(super) fn detail(i: usize, elapsed: std::time::Duration) {
    DETAIL.with(|x| {
        let mut values = x.get();
        values[i] += elapsed.as_nanos() as u64;
        x.set(values)
    });
}
pub(super) fn add(i: usize, n: u64) {
    COST.with(|x| {
        let mut a = x.get();
        a[i] += n;
        x.set(a)
    })
}
type Group = (BTreeMap<String, Stream>, BTreeSet<u64>);
// Only resolve independent key images on workers. State owners and targets
// can span partitions, so reconcile all removals before emitting any winner.
pub(super) fn shards(cut: &LiveCut, high: FoldMap<String, u64>) -> Result<Vec<Group>> {
    let mut parts: [Vec<_>; 4] = Default::default();
    for (key, h) in high {
        let shard = dostoevsky_format::crc32c::checksum(key.as_bytes()) as usize % 4;
        parts[shard].push((key, h));
    }
    std::thread::scope(|scope| {
        let mut jobs = vec![];
        for part in parts {
            jobs.push(
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || -> Result<Group> {
                        let mut streams = BTreeMap::new();
                        let mut removed = BTreeSet::new();
                        let mut base = cut.resolve(part.iter().map(|(k, _)| mask(b'k', k.as_bytes())))?;
                        for (key, h) in part {
                            let mut state = LiveCut::decode_stream(base.remove(&mask(b'k', key.as_bytes())))?;
                            if h > state.high {
                                state.high = h;
                                removed.extend(std::mem::take(&mut state.ids));
                            }
                            streams.insert(key, state);
                        }
                        Ok((streams, removed))
                    })
                    .map_err(from_io)?,
            );
        }
        jobs.into_iter().map(|j| j.join().map_err(|_| bad())?).collect()
    })
}

fn trial(mode: &str, pattern: &str, n: usize) -> Result<()> {
    let variant = std::env::var("PIPE_KEYS").unwrap_or_default();
    wide::MODE.with(|m| {
        m.set(match variant.as_str() {
            "blake" => 1,
            "exact" => 2,
            _ => 0,
        })
    });
    let dual = mode.contains("dual");
    let fused = mode.starts_with("direct");
    let parallel = mode.ends_with('4');
    let ctx = Context::background();
    let root = temp_store_dir("pipe6");
    let w = SegmentWriter::open(&root, &ctx)?;
    let mut slot = Some(Arc::new(LiveCut {
        levels: std::env::var_os("PIPE_LEVELS").map(|_| Arc::default()),
        forward: std::env::var_os("PIPE_FORWARD").map(|_| {
            if std::env::var_os("PIPE_HINT").is_some() {
                {
                    let mut f = forward::Forward::hinted();
                    f.managed = std::env::var_os("PIPE_MANAGED").is_some();
                    f.vertical = std::env::var_os("PIPE_VERTICAL").is_some();
                    Arc::new(f)
                }
            } else {
                Arc::default()
            }
        }),
        exact: matches!(variant.as_str(), "v9" | "blind" | "cluster"),
        blind: matches!(variant.as_str(), "blind" | "cluster"),
        clustered: variant == "cluster",
        ..LiveCut::default()
    }));
    let mut buffer = mode
        .contains("buffer")
        .then(|| buffered::Buffer::new(slot.as_ref().unwrap().clone(), mode.contains("delta")));
    let hot = (n / 2).min(1000);
    let mut weights = vec![];
    let mut sum = 0.;
    for i in 1..=hot {
        sum += 1. / i as f64;
        weights.push(sum)
    }
    let mut rng = 71u64;
    let mut orders = vec![3; hot];
    let mut expected = Snapshot::default();
    let mut captured = Vec::new();
    let mut buf = if fused && dual {
        Vec::with_capacity(2 << 20)
    } else {
        vec![]
    };
    let mut peak = 0;
    let mut reused = 0;
    let mut pin = None;
    let mut prior = 0;
    let initial = if pattern == "distinct" && std::env::var_os("PIPE_2M").is_some() {
        2_000_000.max(n)
    } else {
        n
    };
    let random = std::env::var_os("PIPE_RANDOM").is_some();
    let mut ids: Vec<u32> = if random { (0..initial as u32).collect() } else { vec![] };
    if random {
        assert!(pattern == "distinct" && initial >= n);
        let mut x = 0xbad5eedu64;
        for i in 0..n {
            x = x.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            z ^= z >> 31;
            ids.swap(i, i + ((z as u128 * (initial - i) as u128) >> 64) as usize);
        }
        ids.truncate(n);
        ids.shrink_to_fit();
    }
    for seed in [true, false] {
        #[cfg(target_env = "gnu")]
        for counter in [&TRIM_NS, &TRIM_CALLS, &TRIM_RECLAIMED] {
            counter.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        DEFER_LEVELS.store(
            !seed && std::env::var_os("PIPE_DEFER_LEVELS").is_some(),
            std::sync::atomic::Ordering::Relaxed,
        );
        let count = if !seed {
            n
        } else if pattern == "zipf" {
            hot
        } else {
            initial
        };
        if !seed && std::env::var_os("PIPE_COLD").is_some() {
            assert!(std::process::Command::new("python3")
                .arg(std::env::var_os("PIPE_COLD").unwrap())
                .arg(&root)
                .status()
                .unwrap()
                .success());
        }
        DIAG.with(|s| s.set(Diagnostics::default()));
        let mut prep = Duration::ZERO;
        let mut publish = Duration::ZERO;
        let mut project = Duration::ZERO;
        LOOKUPS.with(|v| v.set((0, 0)));
        STAGES.with(|s| *s.borrow_mut() = [0; 10]);
        store::LEAVES.with(|s| *s.borrow_mut() = [0; 7]);
        let mut ns = [0u64; 6];
        COST.with(|x| x.set([0; 10]));
        let geometry = |c: &LiveCut| c.runs.iter().map(|r| r.level).collect::<Vec<_>>();
        let initial_live = geometry(slot.as_ref().unwrap());
        let hist = w.index_stats();
        store::TRAFFIC.with(|v| v.set([0; 4]));
        store::levels::KEY_BYTES.store(0, std::sync::atomic::Ordering::Relaxed);
        store::WRITTEN.store(0, std::sync::atomic::Ordering::Relaxed);
        for timer in [&store::BUILD_NS, &store::LEVEL_MERGE_NS, &store::SAVE_NS, &store::GC_NS] {
            timer.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        let group = if seed {
            1
        } else {
            std::env::var("PIPE_GROUP")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(1)
        };
        assert!(matches!(group, 1 | 8 | 16));
        if let Some(b) = buffer.as_mut() {
            b.split = !seed && std::env::var_os("PIPE_BACKGROUND").is_some();
        }
        let mut pending = Vec::new();
        let mut charge = 0;
        let overlap = !seed && std::env::var_os("PIPE_OVERLAP").is_some();
        let fixture_start = Instant::now();
        let prebuilt = if overlap && std::env::var_os("PIPE_PREBUILT").is_some() {
            assert!(pattern == "distinct" && group == 1);
            Some(
                (0..count)
                    .step_by(1024)
                    .map(|lo| {
                        (lo..count.min(lo + 1024))
                            .map(|i| {
                                let i = if random { ids[i] as usize } else { i };
                                put(&format!("k{i}"), &format!("fresh item{i}"), 4)
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        let fixture_prep = fixture_start.elapsed();
        let begin = Instant::now();
        if overlap {
            assert!(dual && fused && pattern == "distinct" && group == 1);
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            (publish, project, peak) = std::thread::scope(|scope| {
                let ids = &ids;
                scope.spawn(move || {
                    if let Some(batches) = prebuilt {
                        for batch in batches {
                            if tx.send(batch).is_err() {
                                break;
                            }
                        }
                        return;
                    }
                    for lo in (0..count).step_by(1024) {
                        let batch = (lo..count.min(lo + 1024))
                            .map(|i| {
                                let i = if random { ids[i] as usize } else { i };
                                put(&format!("k{i}"), &format!("fresh item{i}"), 4)
                            })
                            .collect();
                        if tx.send(batch).is_err() {
                            break;
                        }
                    }
                });
                buffered::overlap(&w, &ctx, buffer.as_mut().unwrap(), rx.into_iter())
            })?;
        } else {
            for lo in (0..count).step_by(1024) {
                let t = Instant::now();
                let docs: Vec<_> = (lo..count.min(lo + 1024))
                    .map(|i| {
                        if seed {
                            if pattern == "stale" && i >= hot && i % 2 == 1 {
                                return put(
                                    &format!("k{i}"),
                                    &format!("---\nstate_key: s{i}\n---\noriginal item{i}"),
                                    3,
                                );
                            }
                            return put(&format!("k{i}"), &format!("original item{i}"), 3);
                        }
                        let i = if random { ids[i] as usize } else { i };
                        match pattern {
                            "zipf" => {
                                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                                let x = (rng >> 11) as f64 / 9007199254740992. * sum;
                                let j = weights.partition_point(|&p| p <= x).min(hot - 1);
                                orders[j] += 1;
                                put(&format!("k{j}"), &format!("fresh item{i}"), orders[j])
                            }
                            "stale" => {
                                let j = hot + i;
                                let meta = if i >= n / 2 {
                                    String::new()
                                } else if j.is_multiple_of(2) {
                                    format!("---\nsupersedes_offset: {j}\n---\n")
                                } else {
                                    format!("---\nstate_key: s{j}\n---\n")
                                };
                                put(&format!("k{}", i % hot), &format!("{meta}stale item{i}"), 1)
                            }
                            _ if std::env::var_os("PIPE_LONG").is_some() => put(
                                &format!("k{i}"),
                                &format!(
                                    "fresh item{i} {}",
                                    (0..8)
                                        .map(|j| format!("/src/engine/live/{}file{j}.rs", "a".repeat(48)))
                                        .collect::<Vec<_>>()
                                        .join(" ")
                                ),
                                4,
                            ),
                            _ => put(&format!("k{i}"), &format!("fresh item{i}"), 4),
                        }
                    })
                    .collect();
                prep += t.elapsed();
                let t = Instant::now();
                let length = docs.len();
                let reserved = if let Some(b) = buffer.as_mut() {
                    let bytes = docs
                        .iter()
                        .map(|p| 128 + p.0.key.len() + p.0.id.len() + p.0.value.as_ref().map_or(0, Vec::len))
                        .sum::<usize>();
                    if group == 1 {
                        b.reserve(&w, &docs)?
                    } else {
                        bytes
                    }
                } else {
                    0
                };
                if dual {
                    if fused {
                        let mut h = hints::Hints::default();
                        if pending.is_empty() {
                            buf.clear();
                        }
                        h.direct = Some(std::mem::take(&mut buf));
                        *w.hints.lock().unwrap() = Some(h);
                    }
                    w.publish_inner(&ctx, docs, if fused { Some(&mut captured) } else { None })?;
                    if fused {
                        buf = w.hints.lock().unwrap().take().unwrap().direct.unwrap();
                        peak = peak.max(buf.len());
                        assert!(buf.capacity() <= 2 << 20);
                    }
                } else {
                    let items: Vec<_> = docs
                        .into_iter()
                        .map(|p| Publication {
                            topic: TOPIC.into(),
                            message: p.0,
                        })
                        .collect();
                    captured = w.node.publish_batch(&ctx, &items)?;
                    for r in &captured {
                        expected.apply(expected.count, &r.key, &r.id, r.value.get().ok_or_else(bad)?);
                    }
                }
                publish += t.elapsed();
                let t = Instant::now();
                if let Some(b) = buffer.as_mut() {
                    if group == 1 {
                        b.apply(&w, &captured, &buf, reserved)?;
                        captured.clear()
                    } else {
                        pending.append(&mut captured);
                        charge += reserved;
                        if pending.len() >= 1024 * group || lo + length == count {
                            b.group_reserve(&w, charge)?;
                            b.apply(&w, &pending, &buf, charge)?;
                            pending.clear();
                            charge = 0;
                        }
                    }
                    project += t.elapsed();
                    continue;
                }
                let cycle = Instant::now();
                w.service_delta(&mut slot, false)?;
                ns[0] += cycle.elapsed().as_nanos() as u64;
                let old = slot.as_ref().unwrap();
                let mut next = old.fork();
                if !fused {
                    captured = w
                        .node
                        .read_batch(
                            &ctx,
                            &Partition::new(TOPIC, 0),
                            next.head.count as i64,
                            Limits {
                                records: length as i64,
                                bytes: 4 << 20,
                            },
                            false,
                        )?
                        .records;
                }
                assert_eq!(captured.len(), length);
                let mut c = Cursor::new(&buf);
                let step = Instant::now();
                let rows = next.fold_records(
                    &captured,
                    |off| {
                        if !dual || !fused {
                            return None;
                        }
                        let pos = c.pos;
                        if c.u64()? != off {
                            c.pos = pos;
                            return None;
                        }
                        let n = c.u32().unwrap() as usize;
                        reused += 1;
                        c.take(n)
                    },
                    parallel,
                    None,
                )?;
                ns[1] += step.elapsed().as_nanos() as u64;
                assert!(c.finished());
                let expected_chain = if dual {
                    w.view.read().unwrap().head.chain
                } else {
                    expected.chain
                };
                assert_eq!(next.head.chain, expected_chain);
                captured.clear();
                let t1 = Instant::now();
                next.append_run(&w.root, sorted(rows))?;
                ns[2] += t1.elapsed().as_nanos() as u64;
                let t1 = Instant::now();
                next.save(&w.root, old)?;
                ns[3] += t1.elapsed().as_nanos() as u64;
                ns[4] += 1;
                slot = Some(Arc::new(next));
                project += t.elapsed();
            }
        }
        let profile = COST.with(Cell::get);
        if !seed {
            eprintln!("{:?}", DIAG.with(Cell::get));
        }
        let leaf_profile = store::LEAVES.with(|s| *s.borrow());
        let t = Instant::now();
        if let Some(b) = buffer.as_mut() {
            slot = Some(b.drain(&w)?);
            reused = b.frames;
            ns[4] = b.flushes as u64;
            b.flushes = 0;
            b.frames = 0;
        } else {
            w.service_delta(&mut slot, true)?;
        }
        if std::env::var_os("PIPE_DEFER_LEVELS").is_some() {
            let old = slot.as_ref().ok_or_else(bad)?.clone();
            let mut next = old.fork();
            if let Some(levels) = &mut next.levels {
                if Arc::make_mut(levels).compact_deferred(&w.root, &next.cache)? {
                    // A published serial must own a run. The reserved empty
                    // key namespace gives this test-only publication a run
                    // without changing any application-visible projection.
                    next.append_run(&w.root, Rows::from([(vec![0], vec![1])]))?;
                    next.save(&w.root, &old)?;
                    slot = Some(Arc::new(next));
                }
            }
        }
        let live_drain = t.elapsed();
        let h = Instant::now();
        if dual {
            w.flush()?
        }
        let hist_drain = h.elapsed();
        let drain = t.elapsed();
        #[cfg(target_env = "gnu")]
        eprintln!(
            "trim_ns={} trim_calls={} trim_reclaimed={}",
            TRIM_NS.load(std::sync::atomic::Ordering::Relaxed),
            TRIM_CALLS.load(std::sync::atomic::Ordering::Relaxed),
            TRIM_RECLAIMED.load(std::sync::atomic::Ordering::Relaxed)
        );
        eprintln!(
            "worker_build_ns={} worker_level_merge_ns={} worker_save_ns={} worker_gc_ns={}",
            store::BUILD_NS.load(std::sync::atomic::Ordering::Relaxed),
            store::LEVEL_MERGE_NS.load(std::sync::atomic::Ordering::Relaxed),
            store::SAVE_NS.load(std::sync::atomic::Ordering::Relaxed),
            store::GC_NS.load(std::sync::atomic::Ordering::Relaxed)
        );
        let elapsed = if std::env::var_os("PIPE_INCLUDE_PREP").is_some() {
            begin.elapsed()
        } else {
            begin.elapsed() - prep
        };
        if std::env::var_os("PIPE_PREBUILT").is_some() && !seed {
            eprintln!(
                "fixture_preparation_ms={:.3} engine_elapsed_ms={:.3} total_sequential_ms={:.3}",
                fixture_prep.as_secs_f64() * 1000.,
                elapsed.as_secs_f64() * 1000.,
                (fixture_prep + elapsed).as_secs_f64() * 1000.
            );
        }
        #[cfg(target_env = "gnu")]
        if !seed {
            allocator_report();
        }
        let cut = slot.as_ref().unwrap();
        let after = w.index_stats();
        if let Some(l) = &cut.levels {
            eprintln!(
                "level_bytes={} layout={:?}",
                store::levels::KEY_BYTES.load(std::sync::atomic::Ordering::Relaxed),
                l.stats()
            )
        }
        if let Some(f) = &cut.forward {
            eprintln!("forward_stats={:?}", f.stats(&w.root, cut.serial)?)
        }
        eprintln!("seed={seed} live_drain_ms={:.3} historical_drain_ms={:.3} live_merge_bytes={} historical_merge_bytes={} live_runs={}->{} levels={:?}->{:?} historical_runs={}->{} leaf_loads_state={} leaf_loads_membership={} leaf_loads_counter={} leaf_other={}",live_drain.as_secs_f64()*1000.,hist_drain.as_secs_f64()*1000.,store::WRITTEN.load(std::sync::atomic::Ordering::Relaxed),after.2-hist.2,initial_live.len(),cut.runs.len(),initial_live,geometry(cut),hist.0,after.0,store::TRAFFIC.with(Cell::get)[0],store::TRAFFIC.with(Cell::get)[1],store::TRAFFIC.with(Cell::get)[2],store::TRAFFIC.with(Cell::get)[3]);
        let (all, bypass) = probes();
        if seed {
            pin = Some(cut.clone());
            prior = count;
            reused = 0;
            continue;
        }
        eprintln!(
            "leaf_reads={} read_ms={:.3} crc_ms={:.3}",
            leaf_profile[0],
            leaf_profile[2] as f64 / 1e6,
            leaf_profile[3] as f64 / 1e6
        );
        eprintln!("random={random} rotation_join_ms={:.3} slice_probe_ms={:.3} fold_wall_ms={:.3} pack_ms={:.3} sort_ms={:.3} key_resolve_ms={:.3} worker_wait_ms={:.3} fold_sched_ms={:.3}",profile[3] as f64/1e6,profile[4] as f64/1e6,profile[5] as f64/1e6,profile[1] as f64/1e6,profile[6] as f64/1e6,profile[7] as f64/1e6,profile[8] as f64/1e6,profile[9] as f64/1e6);
        eprintln!("stages_ns={:?} project_ns={ns:?}", STAGES.with(|s| *s.borrow()));
        eprintln!("lookup_pack_bytes_rotate={:?}", COST.with(Cell::get));
        let fresh = if pattern == "zipf" {
            orders.iter().filter(|&&order| order > 3).count()
        } else if pattern == "stale" {
            0
        } else {
            n
        };
        let original = match pattern {
            "stale" => n - n / 2,
            "zipf" => hot - fresh,
            _ => initial - n,
        };
        let digest = if wide::enabled() {
            assert_eq!(pattern, "distinct");
            let reopened = LiveCut::load(&w.root)?;
            assert_eq!(reopened.head.chain, cut.head.chain);
            assert_eq!(wide::counts(&reopened, b"fresh")?.live, n as u64);
            assert_eq!(wide::counts(&reopened, b"original")?.live, original as u64);
            assert_eq!(wide::counts(pin.as_ref().unwrap(), b"original")?.live, prior as u64);
            assert_eq!(wide::counts(&reopened, b"item0")?, Counts { physical: 2, live: 1 });
            wide::verify(&reopened, b"fresh")?
        } else {
            assert_eq!(cut.term_counts(b"fresh")?.live, fresh as u64);
            assert_eq!(cut.term_counts(b"stale")?.live, 0);
            assert_eq!(cut.term_counts(b"original")?.live, original as u64);
            assert_eq!(pin.as_ref().unwrap().term_counts(b"original")?.live, prior as u64);
            assert_eq!(LiveCut::load(&w.root)?.head.chain, cut.head.chain);
            let term = if fresh == 0 { "original" } else { "fresh" };
            let t = Instant::now();
            let page = cut.search(&ctx, &[term], "", 100)?;
            eprintln!("post_validation_search_ms={:.3}", t.elapsed().as_secs_f64() * 1000.);
            assert_eq!(page.results.len(), 100.min(fresh + original));
            page.results
                .iter()
                .map(|r| (r.offset as u64).wrapping_mul(7919) ^ r.order)
                .sum::<u64>()
        };
        eprintln!(
            "variant={variant} run_bytes={}",
            cut.runs.iter().map(|r| r.size()).sum::<u64>()
        );
        eprintln!("trial mode={mode} pattern={pattern} n={n} prep={prep:?} publication={publish:?} project={project:?} drain={drain:?} eps={:.0} slice={peak} frames={reused} probes={all} bypass={bypass} digest={digest} cut={}",n as f64/elapsed.as_secs_f64(),cut.head.token());
    }
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn delta_pipeline_trial() -> Result<()> {
    if let Ok(mode) = std::env::var("PIPE_MODE") {
        let n = std::env::var("PIPE_N").unwrap().parse::<usize>().unwrap();
        if std::env::var_os("PIPE_2M").is_some() {
            return trial(&mode, "distinct", n);
        }
        for pattern in ["distinct", "zipf", "stale"] {
            trial(&mode, pattern, n)?
        }
    } else {
        trial("direct-dual4", "stale", 2048)?;
        trial("replay-solo", "zipf", 2048)?;
    }
    Ok(())
}

pub(super) fn cpu() -> Option<u64> {
    std::env::var_os("PIPE_CPU")?;
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[derive(Default, Debug, Copy, Clone)]
pub(super) struct Diagnostics {
    pub row_samples: u64,
    pub row_total_bytes: u64,
    pub row_meta_bytes: u64,
    pub row_terms_bytes: u64,
    pub row_producer_bytes: u64,
    pub row_path_bytes: u64,
    pub row_state_bytes: u64,
    pub row_key_bytes: u64,
    pub row_token_occurrences: u64,
    pub row_counter_reuses: u64,
    pub row_counter_inserts: u64,
    #[cfg(not(feature = "live-arena"))]
    pub candidates: u64,
    #[cfg(not(feature = "live-arena"))]
    pub mask_probes: u64,
    pub direct_reads: u64,
    pub forward_reads: u64,
    pub forward_bytes: u64,
    pub guide_group_loads: u64,
    pub guide_pread_crc_ns: u64,
    pub guide_spill_reads: u64,
    pub directory_ns: u64,
    pub bloom_probes: u64,
    pub bloom_probe_ns: u64,
    pub rejects: u64,
    pub fp_leaf_loads: u64,
    pub bypass_loads: u64,
    pub bypass_misses: u64,
    pub membership_misses: u64,
    pub row_decode_and_copy_ns: u64,
    pub hits_loaded: u64,
    pub hits_reused: u64,
    pub forward_decode_ns: u64,
}
thread_local! {pub(super) static DIAG:Cell<Diagnostics>=Cell::default();}
thread_local! {static ROW_PROFILE:bool=std::env::var_os("PIPE_ROW_PROFILE").is_some();}
pub(super) fn row_profile() -> bool {
    ROW_PROFILE.with(|enabled| *enabled)
}
pub(super) fn measure(f: impl FnOnce(&mut Diagnostics)) {
    DIAG.with(|d| {
        let mut v = d.get();
        f(&mut v);
        d.set(v)
    })
}

impl Diagnostics {
    pub(super) fn merge(&mut self, d: Self) {
        self.row_samples += d.row_samples;
        self.row_total_bytes += d.row_total_bytes;
        self.row_meta_bytes += d.row_meta_bytes;
        self.row_terms_bytes += d.row_terms_bytes;
        self.row_producer_bytes += d.row_producer_bytes;
        self.row_path_bytes += d.row_path_bytes;
        self.row_state_bytes += d.row_state_bytes;
        self.row_key_bytes += d.row_key_bytes;
        self.row_token_occurrences += d.row_token_occurrences;
        self.row_counter_reuses += d.row_counter_reuses;
        self.row_counter_inserts += d.row_counter_inserts;
        #[cfg(not(feature = "live-arena"))]
        {
            self.candidates += d.candidates;
            self.mask_probes += d.mask_probes;
        }
        self.direct_reads += d.direct_reads;
        self.forward_reads += d.forward_reads;
        self.forward_bytes += d.forward_bytes;
        self.guide_group_loads += d.guide_group_loads;
        self.guide_pread_crc_ns += d.guide_pread_crc_ns;
        self.guide_spill_reads += d.guide_spill_reads;
        self.directory_ns += d.directory_ns;
        self.bloom_probes += d.bloom_probes;
        self.bloom_probe_ns += d.bloom_probe_ns;
        self.rejects += d.rejects;
        self.fp_leaf_loads += d.fp_leaf_loads;
        self.bypass_loads += d.bypass_loads;
        self.bypass_misses += d.bypass_misses;
        self.membership_misses += d.membership_misses;
        self.row_decode_and_copy_ns += d.row_decode_and_copy_ns;
        self.hits_loaded += d.hits_loaded;
        self.hits_reused += d.hits_reused;
        self.forward_decode_ns += d.forward_decode_ns;
    }
}

#[test]
fn sustained_disk_waves() -> Result<()> {
    use std::sync::atomic::Ordering;
    if std::env::var_os("WAVES18").is_none() {
        return Ok(());
    }
    fn disk(p: &Path) -> u64 {
        dostoevsky_core::goos::read_dir(p)
            .unwrap()
            .into_iter()
            .map(|e| {
                let p = p.join(&e.name);
                if p.is_dir() {
                    disk(&p)
                } else {
                    p.metadata().unwrap().len()
                }
            })
            .sum()
    }
    let ctx = Context::background();
    let seed25 = Instant::now();
    let root = temp_store_dir("sustained18");
    let random = std::env::var_os("PIPE_RANDOM").is_some();
    let mut writer = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
    let maintenance = std::env::var_os("MAINTAIN18").is_some();
    if std::env::var_os("EDIT19").is_some() {
        writer = writer.with_semantic_edits()?;
    } else if maintenance {
        writer = writer.with_frame_accounting()?;
    }
    let slack = std::env::var_os("SLACK19").is_some();
    let routes = std::env::var_os("ROUTE19").is_some();
    eprintln!(
        "slack19={slack} routes19={routes} edits19={}",
        std::env::var_os("EDIT19").is_some()
    );
    if routes {
        writer.writer.node.background_routes()?;
    }
    let overlap_debt = std::env::var_os("OVERLAP18").is_some();
    eprintln!(
        "checked_debt={} overlap={} maintenance={} random={}",
        std::env::var_os("CHECKED18").is_some(),
        overlap_debt,
        maintenance,
        random
    );
    let n = 250000usize;
    let total = 8 * n;
    for start in (0..total).step_by(1024) {
        let docs = (start..total.min(start + 1024))
            .map(|i| put(&format!("k{i}"), &format!("original item{i}"), 3))
            .collect();
        writer.publish_batch(&ctx, docs)?;
    }
    writer.flush()?;
    let pin = writer.snapshot()?;
    let mut writer = writer.with_background_keys()?;
    let seed_ns = seed25.elapsed().as_nanos();
    let v25 = std::env::var_os("V25").is_some();
    let mut seen = vec![false; total];
    let mut x = 0xbad5eedu64;
    let mut distinct = 0;
    let mut cumulative = Duration::ZERO;
    for wave in 1..=8 {
        let fixture_start = Instant::now();
        let mut ids = if random {
            (0..total as u32).collect::<Vec<_>>()
        } else {
            ((wave - 1) * n as u32..wave * n as u32).collect()
        };
        if random {
            for i in 0..n {
                x = x.wrapping_add(0x9e3779b97f4a7c15);
                let mut z = x;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
                z ^= z >> 31;
                ids.swap(i, i + ((z as u128 * (total - i) as u128) >> 64) as usize);
            }
            ids.truncate(n);
            ids.shrink_to_fit();
        }
        for &i in &ids {
            if !std::mem::replace(&mut seen[i as usize], true) {
                distinct += 1;
            }
        }
        #[cfg(feature = "codec-probe")]
        let raw = v25.then(|| ids.iter().copied().map(verified::Raw25::new).collect::<Vec<_>>());
        let fixture_ns = fixture_start.elapsed().as_nanos();
        let clocks = v25.then(multiget::clocks25);
        let old = writer.snapshot()?;
        let start_l0 = old.levels.as_ref().unwrap().stats()[0].0;
        drop(old);
        store::levels::KEY_BYTES.store(0, Ordering::Relaxed);
        store::LEVEL_MERGE_NS.store(0, Ordering::Relaxed);
        store::WRITTEN.store(0, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let start = Instant::now();
        if overlap_debt && wave > 1 {
            assert!(writer.schedule_posting_settlement()?);
        }
        let (publish, project, _) = std::thread::scope(|scope| {
            #[cfg(feature = "codec-probe")]
            if let Some(raw) = raw.as_ref() {
                return immediate::prebuilt25(&mut writer, &ctx, raw, u64::from(wave) + 3);
            }
            let ids = &ids;
            if std::env::var_os("UPSTREAM22").is_some() {
                return immediate::upstream(&mut writer, &ctx, ids, u64::from(wave) + 3);
            }
            scope.spawn(move || {
                for batch in ids.chunks(1024) {
                    let docs = batch
                        .iter()
                        .map(|i| put(&format!("k{i}"), &format!("fresh item{i}"), u64::from(wave) + 3))
                        .collect();
                    if tx.send(docs).is_err() {
                        break;
                    }
                }
            });
            if std::env::var_os("IMMEDIATE21").is_some() {
                immediate::run(&writer.writer, &ctx, &mut writer.buffer, rx.into_iter())
            } else if std::env::var_os("FANOUT20").is_some() {
                buffered::fan::run(&writer.writer, &ctx, &mut writer.buffer, rx.into_iter())
            } else {
                buffered::overlap(&writer.writer, &ctx, &mut writer.buffer, rx.into_iter())
            }
        })?;
        let end = Instant::now();
        if routes {
            writer.writer.node.drain_routes()?;
        }
        if slack {
            writer.flush_slack_debt()?
        } else if overlap_debt && std::env::var_os("CHECKED18").is_some() {
            writer.flush_checked_debt()?;
        } else if overlap_debt {
            writer.flush()?;
            let state = writer.snapshot()?;
            let (p, l) = state.forward.as_ref().unwrap().totals();
            if u128::from(p) * 5 > u128::from(l) * 8 || state.term_counts(b"original")?.needs_purge() {
                writer.flush_maintained()?
            }
        } else if maintenance {
            writer.flush_maintained()?
        } else {
            writer.flush()?
        }
        let drain = end.elapsed();
        let elapsed = start.elapsed();
        if let Some(before) = clocks {
            let after = multiget::clocks25();
            let ns: Vec<_> = after.iter().zip(before).map(|(b, a)| b - a).collect();
            assert_eq!(ns.len(), 3);
            #[cfg(target_os = "linux")]
            let (allocated, resident) = allocator25();
            #[cfg(not(target_os = "linux"))]
            let (allocated, resident) = (0, 0);
            eprintln!("seed_ns={seed_ns} fixture_ns={fixture_ns} worker0_ns={} worker1_ns={} worker2_ns={} allocated_bytes={allocated} resident_bytes={resident}",ns[0],ns[1],ns[2]);
        }
        cumulative += elapsed;
        let cut = writer.snapshot()?;
        assert_eq!(cut.head.count, total as u64 + u64::from(wave) * n as u64);
        assert_eq!(cut.term_counts(b"fresh")?.live, distinct);
        assert_eq!(cut.term_counts(b"original")?.live, total as u64 - distinct);
        assert_eq!(pin.term_counts(b"original")?.live, total as u64);
        let reopened = LiveCut::load(&writer.writer.root)?;
        assert_eq!(reopened.head.chain, cut.head.chain);
        assert_eq!(reopened.term_counts(b"fresh")?, cut.term_counts(b"fresh")?);
        let (max, dead, dirty, terms, over_slack) = store::wave_debt(&cut)?;
        if maintenance {
            assert_eq!(over_slack, 0);
            if !slack {
                assert_eq!(dirty, 0);
                assert!(max <= 2000);
            }
            let (p, l) = cut.forward.as_ref().unwrap().totals();
            assert_eq!(reopened.forward.as_ref().unwrap().totals(), (p, l));
            assert!(u128::from(p) * 5 <= u128::from(l) * 8);
            eprintln!("ledger_bytes={p} live_bytes={l}");
        }
        let (count, forward, map) = cut.forward.as_ref().unwrap().stats(&writer.writer.root, cut.serial)?;
        let [l0, l1, l2] = cut.levels.as_ref().unwrap().stats().map(|v| v.0);
        let rss = fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find(|s| s.starts_with("VmHWM:"))
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .to_string();
        let (key_bytes, ordinary_bytes) = store::key_stats(&cut);
        eprintln!("key_filter_bytes={key_bytes} ordinary_filter_bytes={ordinary_bytes}");
        eprintln!("wave={wave} eps={:.0} elapsed_ms={:.3} cumulative_eps={:.0} publish_ms={:.3} project_ms={:.3} drain_ms={:.3} hwm_kib={rss} disk={} start_l0={start_l0} l0={l0} l1={l1} l2={l2} ordinary={} key_bytes={} merge_ns={} ordinary_bytes={} fwd_segments={count} forward={forward} map={map} over_slack={over_slack} max_pl_milli={max} dead={dead} dirty={dirty} terms={terms} distinct={distinct} cut={}",n as f64/elapsed.as_secs_f64(),elapsed.as_secs_f64()*1e3,wave as f64*n as f64/cumulative.as_secs_f64(),publish.as_secs_f64()*1e3,project.as_secs_f64()*1e3,drain.as_secs_f64()*1e3,disk(&root),cut.runs.len(),store::levels::KEY_BYTES.load(Ordering::Relaxed),store::LEVEL_MERGE_NS.load(Ordering::Relaxed),store::WRITTEN.load(Ordering::Relaxed),cut.head.token());
    }
    assert_eq!(pin.search(&ctx, &["item0"], "", 1)?.results[0].order, 3);
    drop(writer);
    drop(pin);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(target_os = "linux")]
fn allocator25() -> (usize, usize) {
    type Ctl =
        unsafe extern "C" fn(*const libc::c_char, *mut libc::c_void, *mut usize, *mut libc::c_void, usize) -> i32;
    // SAFETY: the v25 harness preloads jemalloc. Check the symbol before
    // calling its mallctl ABI with appropriately sized writable destinations.
    unsafe {
        let p = libc::dlsym(libc::RTLD_DEFAULT, c"mallctl".as_ptr());
        assert!(!p.is_null(), "preload jemalloc for v25");
        let ctl: Ctl = std::mem::transmute(p);
        let mut epoch = 1u64;
        assert_eq!(
            ctl(
                c"epoch".as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::addr_of_mut!(epoch).cast(),
                8
            ),
            0
        );
        let read = |key: &std::ffi::CStr| {
            let mut n = 0usize;
            let mut len = std::mem::size_of::<usize>();
            assert_eq!(
                ctl(
                    key.as_ptr(),
                    std::ptr::addr_of_mut!(n).cast(),
                    &mut len,
                    std::ptr::null_mut(),
                    0
                ),
                0
            );
            assert_eq!(len, std::mem::size_of::<usize>());
            n
        };
        (read(c"stats.allocated"), read(c"stats.resident"))
    }
}

#[test]
fn bundle26_source() -> Result<()> {
    let Some(dir) = std::env::var_os("DOST26_SOURCE") else {
        return Ok(());
    };
    let root = PathBuf::from(dir);
    fs::create_dir(&root).map_err(from_io)?;
    let ctx = Context::background();
    let mut w = SegmentWriter::open(&root, &ctx)?
        .into_managed_live(&ctx)?
        .with_semantic_edits()?;
    let n = std::env::var("DOST26_N")
        .unwrap_or("2000000".into())
        .parse::<usize>()
        .unwrap();
    for start in (0..n).step_by(1024) {
        w.publish_batch(
            &ctx,
            (start..n.min(start + 1024))
                .map(|i| put(&format!("k{i}"), &format!("original item{i}"), 3))
                .collect(),
        )?;
    }
    w.flush()?;
    w.publish_batch(&ctx, vec![put("k42", "replacement item42", 4)])?;
    w.flush()?;
    let live = w.snapshot()?;
    assert!(live.search(&ctx, &["original", "item42"], "", 10)?.results.is_empty());
    assert_eq!(w.writer.search(&ctx, &["original", "item43"], "", 10)?.results.len(), 1);
    eprintln!("source_cut={}", live.head.token());
    Ok(())
}
