use super::super::super::tests::temp_store_dir;
use super::super::tests::put;
use super::*;
#[test]
fn delta_fold_matches_scalar_across_cuts() -> Result<()> {
    let root = temp_store_dir("delta-fold");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    let mut oracle = w.current_index();
    let mut seed = 113u64;
    let mut proof = LiveCut {
        serial: 100000,
        ..LiveCut::default()
    };
    for wave in 0..18 {
        let mut docs = Vec::new();
        for i in 0..31 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let key = format!("item{}", (seed >> 16) % 29);
            let pos = wave * 31 + i;
            let state = if seed.is_multiple_of(3) {
                format!("state_key: owner{}\n", (seed >> 28) % 11)
            } else {
                String::new()
            };
            let target = if seed.is_multiple_of(2) && pos > 0 {
                format!("supersedes_offset: {}\n", pos - 1)
            } else {
                String::new()
            };
            docs.push(put(
                &key,
                &format!("---\n{state}{target}---\ncommon common term{} sample{pos}", seed % 7),
                1 + seed % 5,
            ));
        }
        w.publish_batch(&c, docs)?;
        let cut = w.delta_snapshot(&c)?;
        proof.backlog(&w, &c, cut.head.count, cut.head.chain)?;
        for terms in [&["common"][..], &["common", "term1"], &["missing"]] {
            let got = cut.search(&c, terms, "", 999)?;
            assert_eq!(
                got.results,
                proof.search(&c, terms, "", 999)?.results,
                "two pass wave {wave}"
            );
            assert_eq!(got.results, oracle.search(&c, terms, "", 999)?.results, "wave {wave}");
            assert_eq!(w.fetch_checked(&got, &c)?.len(), got.results.len());
        }
    }
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn delta_purge_pins_and_reopens() -> Result<()> {
    let root = temp_store_dir("delta-purge");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    w.publish_batch(
        &c,
        (0..250)
            .map(|i| put(&format!("k{i}"), &format!("hot hot record{i}"), 3))
            .collect(),
    )?;
    let old = w.delta_snapshot(&c)?;
    w.publish_batch(
        &c,
        (0..249)
            .map(|i| put(&format!("k{i}"), &format!("cold newer{i}"), 4))
            .collect(),
    )?;
    let debt = w.delta_snapshot(&c)?;
    assert_eq!(debt.term_counts(b"hot")?, Counts { physical: 250, live: 1 });
    let forward = debt.get(&doc_key(249))?;
    assert!(w.purge_live_term(&c, &debt, b"hot")?);
    assert!(!w.purge_live_term(&c, &debt, b"hot")?);
    let fresh = w.delta_snapshot(&c)?;
    assert_eq!(fresh.get(&doc_key(249))?, forward);
    assert_eq!(fresh.term_counts(b"hot")?, Counts { physical: 1, live: 1 });
    assert_eq!(old.search(&c, &["hot"], "", 300)?.results.len(), 250);
    w.publish_batch(&c, vec![put("z", "---\nsupersedes_offset: 249\n---\nother", 5)])?;
    w.flush()?;
    drop(w);
    let w = SegmentWriter::open(&root, &c)?;
    let empty = w.delta_snapshot(&c)?;
    assert_eq!(empty.term_counts(b"hot")?, Counts { physical: 1, live: 0 });
    w.publish_batch(&c, vec![put("k249", "hot stale", 2)])?;
    assert!(w.delta_snapshot(&c)?.search(&c, &["hot"], "", 300)?.results.is_empty());
    assert_eq!(old.search(&c, &["hot"], "", 300)?.results.len(), 250);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn delta_rejects_corrupt_leaf_without_filter() -> Result<()> {
    let root = temp_store_dir("delta-corrupt");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    w.publish_batch(&c, vec![put("a", "test", 1)])?;
    w.delta_snapshot(&c)?;
    w.flush()?;
    let p = w.root.join("view-0000000000000001.kv");
    drop(w);
    let mut bytes = fs::read(&p).unwrap();
    bytes[0] ^= 1;
    fs::write(p, bytes).unwrap();
    let w = SegmentWriter::open(&root, &c)?;
    assert!(w
        .delta_snapshot(&c)
        .and_then(|cut| cut.search(&c, &["test"], "", 1))
        .is_err());
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn delta_stale_source_still_revokes_cross_key_owner() -> Result<()> {
    let root = temp_store_dir("delta-owner");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    w.publish_batch(
        &c,
        vec![
            put("z", "---\nstate_key: shared\n---\nrecord original", 1),
            put("a", "record first", 3),
            put("a", "record second", 3),
        ],
    )?;
    let before = w.delta_snapshot(&c)?;
    w.publish_batch(
        &c,
        vec![
            put(
                "a",
                "---\nstate_key: shared\nsupersedes_offset: 1\n---\nrecord stale",
                1,
            ),
            put("a", "record retry", 2),
        ],
    )?;
    let after = w.delta_snapshot(&c)?;
    assert_eq!(before.term_counts(b"record")?.live, 3);
    let page = after.search(&c, &["record"], "", 10)?;
    assert_eq!(page.results.iter().map(|r| r.offset).collect::<Vec<_>>(), [2]);
    assert_eq!(after.term_counts(b"record")?, Counts { physical: 3, live: 1 });
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn delta_unpublished_run_ignored_after_restart() -> Result<()> {
    let root = temp_store_dir("delta-orphan");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    w.publish_batch(&c, vec![put("x", "visible", 1)])?;
    let mut orphan = w.delta_snapshot(&c)?.fork();
    orphan.append_run(&w.root, Rows::from([(doc_key(0), vec![])]))?;
    w.flush()?;
    drop(w);
    let w = SegmentWriter::open(&root, &c)?;
    assert_eq!(w.delta_snapshot(&c)?.search(&c, &["visible"], "", 1)?.results.len(), 1);
    w.publish_batch(&c, vec![put("x", "another", 2)])?;
    assert_eq!(w.delta_snapshot(&c)?.search(&c, &["another"], "", 1)?.results.len(), 1);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

/// Diagnostic workload. Set DELTA_WAVE_KEYS=50000 and run only this test in release.
#[test]
fn delta_two_refresh_waves() -> Result<()> {
    let size = std::env::var("DELTA_WAVE_KEYS").map_or(512, |v| v.parse::<usize>().unwrap());
    let root = temp_store_dir("delta-waves");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    if std::env::var_os("DELTA_NO_HINTS").is_none() {
        w.enable_delta_hints();
    }
    let novel = std::env::var_os("DELTA_NOVEL").is_some();
    for wave in 0..3 {
        let tag = if novel {
            ["ite0", "ite1", "ite2"][wave as usize]
        } else {
            "item"
        };
        STAGES.with(|s| *s.borrow_mut() = [0; 10]);
        let mut prep = std::time::Duration::ZERO;
        let start = Instant::now();
        for lo in (0..size).step_by(512) {
            let before = Instant::now();
            let docs = (lo..(lo + 512).min(size))
                .map(|i| {
                    put(
                        &format!("task{i}"),
                        &format!("running group{} wave{wave} {tag}{i}", i % 997),
                        wave + 1,
                    )
                })
                .collect();
            prep += before.elapsed();
            w.publish_batch(&c, docs)?;
        }
        let ingest = start.elapsed();
        let refresh = Instant::now();
        let cut = w.drain_delta(&c)?;
        cut.memory(&w, "drain", None);
        let elapsed = refresh.elapsed();
        let [core, legacy, checkpoint, decode, state, forward, counters, rows, terms, dict_counter] =
            STAGES.with(|s| *s.borrow());
        eprintln!("ns prep={} core={core} legacy={legacy} checkpoint={checkpoint} decode={decode} state={state} forward={forward} counters={} rows={rows} terms={}",prep.as_nanos(),counters+dict_counter,terms);
        if novel && wave > 0 {
            assert_eq!(cut.term_counts(b"ite00")?.live, 0);
            assert_eq!(cut.term_counts(format!("{tag}0").as_bytes())?.live, 1);
        }
        let n = cut.term_counts(b"running")?;
        assert_eq!(
            n,
            Counts {
                physical: size as u64 * (wave + 1),
                live: size as u64
            }
        );
        let hits = cut.search(&c, &["running", "group0"], "", 100)?;
        assert_eq!(hits.results.len(), size.div_ceil(997).min(100));
        assert!(hits.results.iter().all(|r| r.order == wave + 1));
        eprintln!(
            "keys={size} wave={wave} runs={} publish={ingest:?} refresh={elapsed:?} hits={} counts={n:?}",
            cut.runs.len(),
            hits.results.len()
        );
        if wave == 2 {
            let t = Instant::now();
            assert!(w.purge_live_term(&c, &cut, b"running")?);
            let next = w.delta_snapshot(&c)?;
            assert_eq!(next.term_counts(b"running")?.physical, n.live);
            eprintln!("purge={:?}", t.elapsed());
            assert_eq!(next.search(&c, &["running", "group0"], "", 100)?.results, hits.results);
        }
    }
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn delta_batched_purge_merge_and_retire() -> Result<()> {
    let root = temp_store_dir("delta-batched");
    let c = Context::background();
    let w = Arc::new(SegmentWriter::open(&root, &c)?);
    w.publish_batch(
        &c,
        vec![
            put("x", "alpha beta left", 4),
            put("x", "alpha beta right", 4),
            put("y", "alpha beta third", 1),
        ],
    )?;
    let old = w.delta_snapshot(&c)?;
    let first = w.root.join("view-0000000000000001.kv");
    w.publish_batch(
        &c,
        vec![
            put("z", "---\nsupersedes_offset: 0\n---\nremoved", 1),
            put("y", "other", 2),
        ],
    )?;
    let debt = w.delta_snapshot(&c)?;
    let job = w.purge_live_debt_async(c.clone(), debt.clone())?;
    assert!(job.join().unwrap()? >= 2);
    let cleaned = w.delta_snapshot(&c)?;
    assert_eq!(cleaned.serial, debt.serial + 1);
    assert_eq!(fs::metadata(w.root.join("DELTA")).unwrap().len(), 64);
    for term in [b"alpha".as_slice(), b"beta"] {
        assert_eq!(cleaned.term_counts(term)?, Counts { physical: 1, live: 1 });
    }
    drop(debt);
    drop(cleaned);
    for i in 0..130 {
        w.publish_batch(&c, vec![put("r", &format!("other {i}"), i + 1)])?;
        let cut = w.delta_snapshot(&c)?;
        assert!(cut.runs.len() <= 32);
    }
    w.drain_delta(&c)?;
    assert!(first.exists());
    assert_eq!(old.search(&c, &["alpha"], "", 4)?.results.len(), 3);
    drop(old);
    assert!(!first.exists());
    w.flush()?;
    drop(w);
    let w = SegmentWriter::open(&root, &c)?;
    let cut = w.delta_snapshot(&c)?;
    let hits = cut.search(&c, &["alpha", "beta"], "", 3)?;
    assert_eq!(hits.results.iter().map(|h| h.offset).collect::<Vec<_>>(), [1]);
    w.publish_batch(&c, vec![put("x", "---\nsupersedes_offset: 1\n---\nalpha stale", 3)])?;
    assert!(w.delta_snapshot(&c)?.search(&c, &["alpha"], "", 4)?.results.is_empty());
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn delta_over_16mib_posting_and_root_integrity() -> Result<()> {
    let root = temp_store_dir("delta-blocks");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    let mut next = LiveCut::default();
    let total = 2_097_153u64;
    let mut pos = 0;
    next.append_sorted(&w.root, total.div_ceil(postings::PER_BLOCK), || {
        if pos == total {
            return Ok(None);
        }
        let k = postings::block(1, 1, pos / postings::PER_BLOCK);
        let mut b = Vec::new();
        for _ in 0..(total - pos).min(postings::PER_BLOCK) {
            write_u64(&mut b, pos);
            pos += 1;
        }
        Ok(Some((k, b)))
    })?;
    next.save(&w.root, &LiveCut::default())?;
    let loaded = LiveCut::load(&w.root)?;
    let mut offsets = Postings::new(&loaded, &1u32.to_be_bytes())?;
    for off in 0..total {
        assert_eq!(offsets.read()?, Some(off))
    }
    assert_eq!(offsets.read()?, None);
    let p = w.root.join("DELTA");
    let mut b = fs::read(&p).unwrap();
    b[20] ^= 1;
    fs::write(p, b).unwrap();
    assert!(LiveCut::load(&w.root).is_err());
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn delta_shared_offsets_64_term_purge() -> Result<()> {
    let root = temp_store_dir("delta-many");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    let terms = (0..64).map(|i| format!("tag{i}")).collect::<Vec<_>>();
    let labels = terms.join(" ");
    for wave in 1..=3 {
        w.publish_batch(
            &c,
            (0..32)
                .map(|i| put(&format!("k{i}"), &format!("{labels} v{wave} k{i}"), wave))
                .collect(),
        )?;
        w.delta_snapshot(&c)?;
    }
    let before = w.delta_snapshot(&c)?;
    let tags: Vec<_> = terms.iter().map(|s| s.as_bytes()).collect();
    assert_eq!(w.purge_live_terms(&c, &before, &tags)?, 64);
    let after = w.delta_snapshot(&c)?;
    assert_eq!(after.serial, before.serial + 1);
    for tag in tags {
        assert_eq!(after.term_counts(tag)?, Counts { physical: 32, live: 32 });
    }
    let query = terms.iter().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(
        before.search(&c, &query, "", 40)?.results,
        after.search(&c, &query, "", 40)?.results
    );
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn delta_crash_child() -> Result<()> {
    let Some(root) = std::env::var_os("DELTA_CHILD_DIR") else {
        return Ok(());
    };
    let c = Context::background();
    let w = SegmentWriter::open(Path::new(&root), &c)?;
    let phase = std::env::var("DELTA_CHILD_CRASH").unwrap();
    w.publish_batch(&c, vec![put(&phase, &format!("crashtoken{phase}"), 1)])?;
    w.flush()?;
    w.delta_snapshot(&c)?;
    panic!("crash point missed");
}
fn restart_both(root: &Path, count: u64) -> Result<()> {
    use std::os::unix::process::ExitStatusExt;
    for (i, phase) in ["before", "after"].iter().enumerate() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["delta_crash_child", "--nocapture"])
            .env("DELTA_CHILD_CRASH", phase)
            .env("DELTA_CHILD_DIR", root)
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(9));
        let old = LiveCut::load(&root.join(REL))?.head.count;
        assert_eq!(old, count + i as u64 + i as u64);
        let c = Context::background();
        let w = SegmentWriter::open(root, &c)?;
        let recovered = w.delta_snapshot(&c)?;
        assert_eq!(recovered.head.count, count + i as u64 + 1);
        assert_eq!(
            recovered
                .search(&c, &[&format!("crashtoken{phase}")], "", 2)?
                .results
                .len(),
            1
        );
        eprintln!("crash={phase} root={old} recovered={}", recovered.head.count);
    }
    Ok(())
}
#[test]
fn delta_scale_churn() -> Result<()> {
    let big = std::env::var_os("DELTA_SCALE_2M").is_some();
    let root = temp_store_dir("scale-churn");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    if std::env::var_os("DELTA_NO_HINTS").is_none() {
        w.enable_delta_hints();
    }
    let size = if big { 2_000_000 } else { 1024 };
    let mut pin: Option<Arc<LiveCut>> = None;
    let mut count = 0u64;
    for (wave, n) in [size, size / 40, size / 8, size / 40, size / 8].into_iter().enumerate() {
        let t = Instant::now();
        let mut prep = std::time::Duration::ZERO;
        let mut refresh = std::time::Duration::ZERO;
        for lo in (0..n).step_by(512) {
            let end = (lo + 512).min(n);
            let start = Instant::now();
            let docs = (lo..end)
                .map(|i| {
                    put(
                        &format!("task{i}"),
                        &format!("running group{} wave{wave} item{i}", i % 997),
                        1 + wave as u64,
                    )
                })
                .collect();
            prep += start.elapsed();
            w.publish_batch(&c, docs)?;
            let whole = wave > 0 && std::env::var_os("DELTA_WHOLE").is_some();
            if (!whole && end % 32768 == 0) || end == n {
                let s = Instant::now();
                w.delta_snapshot(&c)?;
                refresh += s.elapsed();
                if big && end % 262144 == 0 {
                    eprintln!("seed={end} elapsed={:?}", t.elapsed());
                }
            }
        }
        count += n as u64;
        let published = t.elapsed();
        let cut = w.drain_delta(&c)?;
        cut.memory(&w, "drain", None);
        let elapsed = t.elapsed();
        if big {
            if wave == 4 {
                let cold = LiveCut::load(&w.root)?;
                for (name, view) in [("resident", cut.as_ref()), ("reopened", &cold)] {
                    for prefix in ["item", "item0x"] {
                        let before = super::pipeline::probes();
                        let begin = Instant::now();
                        let resolved =
                            view.resolve((0..4096).map(|i| mask(b't', format!("{prefix}{i}").as_bytes())))?;
                        let after = super::pipeline::probes();
                        assert_eq!(resolved.len(), if prefix == "item" { 4096 } else { 0 });
                        eprintln!(
                            "dict view={name} prefix={prefix} probes={} bypass={} elapsed={:?}",
                            after.0 - before.0,
                            after.1 - before.1,
                            begin.elapsed()
                        );
                    }
                }
            }
            let (_, _, rows, filters) = cut.layout();
            eprintln!("dictionary_probes={:?}", super::pipeline::probes());
            assert!(rows * 10 / 8 > 12 << 20);
            assert!(filters <= 16 << 20);
        }
        assert_eq!(cut.head.count, count);
        assert_eq!(cut.term_counts(b"running")?.live, size as u64);
        let hits = cut.search(&c, &["running", "item0"], "", 2)?;
        assert_eq!(hits.results.len(), 1);
        assert_eq!(hits.results[0].order, wave as u64 + 1);
        if let Some(old) = &pin {
            let p = old.search(&c, &["item0"], "", 2)?;
            assert_eq!(p.results[0].order, 1);
            assert_eq!(w.fetch_checked(&p, &c)?.len(), 1)
        } else {
            pin = Some(cut.clone())
        }
        eprintln!("wave={wave} records={n} prep={prep:?} refresh={refresh:?} through_cut={published:?} drained={elapsed:?} inclusive_eps={:.0} excluding_prep_eps={:.0} layout={:?}",n as f64/elapsed.as_secs_f64(),n as f64/(elapsed-prep).as_secs_f64(),cut.layout());
    }
    w.publish_batch(
        &c,
        (0..128)
            .map(|i| put("tie", &format!("assertion sibling{i}"), 9))
            .collect(),
    )?;
    let tied = w.delta_snapshot(&c)?;
    assert_eq!(tied.term_counts(b"assertion")?.live, 128);
    w.publish_batch(
        &c,
        vec![put(
            "tie",
            &format!("---\nsupersedes_offset: {count}\n---\nassertion losing"),
            8,
        )],
    )?;
    assert_eq!(w.drain_delta(&c)?.term_counts(b"assertion")?.live, 127);
    assert_eq!(tied.search(&c, &["assertion"], "", 200)?.results.len(), 128);
    drop(tied);
    drop(pin);
    w.flush()?;
    drop(w);
    restart_both(&root, count + 129)?;
    let w = SegmentWriter::open(&root, &c)?;
    let latest = w.delta_snapshot(&c)?;
    assert_eq!(latest.term_counts(b"assertion")?.live, 127);
    assert_eq!(latest.term_counts(b"running")?.live, size as u64);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn delta_tie_row_boundary() -> Result<()> {
    for key_len in [1, 7, 128, 255, 1024] {
        let max = (MAX_ROW - 17 - key_len) / 8;
        check_ties(key_len, max)?;
        assert!(check_ties(key_len, max + 1).unwrap_err().is(Kind::Limit));
    }
    assert!(check_ties(usize::MAX, usize::MAX).unwrap_err().is(Kind::Limit));
    Ok(())
}

#[test]
fn delta_handoff_mismatch_replays_checked_bytes() -> Result<()> {
    let root = temp_store_dir("hint-miss");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    w.enable_delta_hints();
    w.publish_batch(
        &c,
        vec![
            put("x", "---\nstate_key: shared\n---\nalpha", 1),
            put("y", "---\nstate_key: shared\n---\nbeta beta", 2),
        ],
    )?;
    let page = w.node.read_batch(
        &c,
        &Partition::new(TOPIC, 0),
        0,
        Limits {
            records: 2,
            bytes: 2048,
        },
        false,
    )?;
    let mut cache = w.hints.lock().unwrap().as_mut().unwrap().take(0, 2);
    assert!(hints::check(&cache[&0], &page.records[0], [0; 32]).is_some());
    assert!(hints::check(&cache[&0], &page.records[0], [1; 32]).is_none());
    *cache.get_mut(&0).unwrap().last_mut().unwrap() ^= 1;
    let mut cut = LiveCut::default();
    let rows = cut.apply_rows(&page.records, &cache)?;
    let mut oracle = LiveCut::default();
    assert_eq!(rows, oracle.apply_rows(&page.records, &HashMap::new())?);
    assert_eq!(cut.head.chain, oracle.head.chain);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

/// Fixed-history control. Standalone publishes directly to the same Node,
/// with no historical lexical writer. Never expose that bypass as a writer API.
#[test]
fn delta_fixed_fanout() -> Result<()> {
    let Ok(mode) = std::env::var("DELTA_MATRIX") else {
        return Ok(());
    };
    let dual = mode == "dual";
    assert!(dual || mode == "solo");
    let n = 250000usize;
    let root = temp_store_dir("fixed-r");
    let c = Context::background();
    let w = SegmentWriter::open(&root, &c)?;
    let mut head = Snapshot::default();
    let mut seed = LiveCut::default();
    for wave in 1..=2 {
        let start = Instant::now();
        let mut prep = std::time::Duration::ZERO;
        for lo in (0..n).step_by(512) {
            let t = Instant::now();
            let docs: Vec<_> = (lo..(lo + 512).min(n))
                .map(|i| {
                    put(
                        &format!("task{i}"),
                        &format!("running group{} wave{wave} item{i}", i % 997),
                        wave,
                    )
                })
                .collect();
            prep += t.elapsed();
            if dual {
                w.publish_batch(&c, docs)?;
            } else {
                let batch: Vec<_> = docs
                    .into_iter()
                    .map(|p| Publication {
                        topic: TOPIC.into(),
                        message: p.0,
                    })
                    .collect();
                for r in w.node.publish_batch(&c, &batch)? {
                    assert_eq!(r.offset, head.count as i64);
                    head.apply(head.count, &r.key, &r.id, r.value.get().unwrap());
                }
            }
        }
        if dual {
            w.flush()?;
            let v = w.view.read().unwrap();
            head.count = v.head.count;
            head.chain = v.head.chain;
        }
        let elapsed = start.elapsed();
        eprintln!(
            "mode={mode} wave={wave} prep={prep:?} publication_ex_prep={:?} total={elapsed:?} cut={}",
            elapsed - prep,
            head.token()
        );
        if wave == 1 {
            seed.backlog(&w, &c, head.count, head.chain)?;
        }
    }
    for r in [1, 4, 8, 16, 32] {
        let base = backlog::split(&seed, &w, &c, r)?;
        assert_eq!(base.runs.len(), r);
        base.save(&w.root, &LiveCut::default())?;
        let mut next = base.fork();
        let t = Instant::now();
        next.backlog(&w, &c, head.count, head.chain)?;
        next.save(&w.root, &base)?;
        let elapsed = t.elapsed();
        assert_eq!(next.runs.len(), r + 1);
        let hits = next.search(&c, &["running", "group0"], "", 100)?;
        assert_eq!(hits.results.len(), 100);
        assert!(hits.results.iter().all(|x| x.order == 2));
        assert_eq!(
            next.term_counts(b"running")?,
            Counts {
                physical: 500000,
                live: 250000
            }
        );
        eprintln!("mode={mode} R={r} refresh={elapsed:?} matches=100");
    }
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn delta_repeat_effects() -> Result<()> {
    let large = std::env::var_os("DELTA_STORM").is_some();
    let keys = if large { 1000 } else { 8 };
    let n = if large { 250000 } else { 64 };
    for (stale, zipf) in [(false, false), (true, false), (false, true)] {
        // Seed every rank once, then sample from a deterministic Zipf(1) CDF.
        let mut sum = 0f64;
        let cdf: Vec<_> = (1..=keys)
            .map(|r| {
                sum += 1.0 / r as f64;
                sum
            })
            .collect();
        let mut orders = vec![0u64; keys];
        let mut rng = 193u64;
        let root = temp_store_dir(if stale { "stale-storm" } else { "ascending-storm" });
        let c = Context::background();
        let w = SegmentWriter::open(&root, &c)?;
        w.enable_delta_hints();
        let seed = if stale { n / 2 + keys } else { 0 };
        for start in (0..seed).step_by(512) {
            let docs = (start..seed.min(start + 512))
                .map(|i| {
                    if i >= n / 2 {
                        return put(&format!("hot{}", i - n / 2), &format!("original seed{i}"), 3);
                    }
                    let header = if i % 2 == 0 {
                        String::new()
                    } else {
                        format!("---\nstate_key: slot{i}\n---\n")
                    };
                    put(&format!("victim{i}"), &format!("{header}victim seed{i}"), 1)
                })
                .collect();
            w.publish_batch(&c, docs)?;
            if (start + 512) % 16384 == 0 {
                w.delta_snapshot(&c)?;
            }
        }
        let pinned = w.drain_delta(&c)?;
        let start = Instant::now();
        for lo in (0..n).step_by(512) {
            let docs = (lo..n.min(lo + 512))
                .map(|i| {
                    let rank = if zipf && i >= keys {
                        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                        let x = ((rng >> 11) as f64 / 9007199254740992.0) * sum;
                        cdf.partition_point(|&v| v <= x).min(keys - 1)
                    } else {
                        i % keys
                    };
                    orders[rank] += 1;
                    let key = format!("hot{rank}");
                    if !stale {
                        return put(&key, &format!("ascending position{i}"), orders[rank]);
                    }
                    let header = if i >= n / 2 {
                        String::new()
                    } else if i % 2 == 0 {
                        format!("---\nsupersedes_offset: {i}\n---\n")
                    } else {
                        format!("---\nstate_key: slot{i}\n---\n")
                    };
                    put(&key, &format!("{header}stale position{i}"), 1)
                })
                .collect();
            w.publish_batch(&c, docs)?;
        }
        let publication = start.elapsed();
        let t = Instant::now();
        let after = w.drain_delta(&c)?;
        let refresh = t.elapsed();
        assert_eq!(after.head.count, (n + seed) as u64);
        if stale {
            assert_eq!(after.term_counts(b"victim")?.live, 0);
            assert_eq!(pinned.term_counts(b"victim")?.live, (n / 2) as u64);
            assert_eq!(after.term_counts(b"original")?.live, keys as u64);
            assert_eq!(after.term_counts(b"stale")?.live, 0);
            assert!(after.get(&mask(b's', b"slot1"))?.is_none());
        } else {
            let hits = after.search(&c, &["ascending"], "", keys)?;
            assert_eq!(hits.results.len(), keys);
            let mut observed: Vec<_> = hits.results.iter().map(|r| r.order).collect();
            observed.sort_unstable();
            orders.sort_unstable();
            assert_eq!(observed, orders);
            assert_eq!(after.term_counts(b"ascending")?.physical, keys as u64);
        }
        let term = if stale { &b"original"[..] } else { &b"ascending"[..] };
        eprintln!("storm stale={stale} zipf={zipf} events={n} keys={keys} publication_with_prep={publication:?} refresh={refresh:?} counts={:?}",after.term_counts(term)?);
        drop(w);
        let reopened = SegmentWriter::open(&root, &c)?;
        let recovered = reopened.delta_snapshot(&c)?;
        assert_eq!(recovered.head.chain, after.head.chain);
        assert_eq!(recovered.term_counts(term)?.live, keys as u64);
        if stale {
            assert_eq!(recovered.term_counts(b"victim")?.live, 0)
        }
        drop(reopened);
        dostoevsky_core::goos::remove_all(&root).map_err(from_io)?;
    }
    Ok(())
}

#[test]
fn delta_shape_boundaries() -> Result<()> {
    let full = std::env::var_os("DELTA_BOUNDARY").is_some();
    for tied in [true, false] {
        let n = if full {
            if tied {
                200000
            } else {
                262145
            }
        } else {
            2024
        };
        let root = temp_store_dir("shape-bounds");
        let ctx = Context::background();
        let w = SegmentWriter::open(&root, &ctx)?;
        for lo in (0..n).step_by(512) {
            let docs = (lo..n.min(lo + 512))
                .map(|i| {
                    put(
                        &format!("k{}", i % 1000),
                        &format!("keyset id{i}"),
                        if tied { 1 } else { 1 + i as u64 / 1000 },
                    )
                })
                .collect();
            w.publish_batch(&ctx, docs)?;
        }
        let t = Instant::now();
        let cut = w.drain_delta(&ctx)?;
        let elapsed = t.elapsed();
        let hits = cut.term_counts(b"keyset")?;
        assert_eq!(hits.live, if tied { n as u64 } else { 1000 });
        let last = cut.search(&ctx, &["keyset"], "", 1000)?;
        assert!(last.results.iter().all(|r| tied || r.offset as usize >= n - 1000));
        let cold = LiveCut::load(&w.root)?;
        assert_eq!(cold.term_counts(b"keyset")?, hits);
        eprintln!(
            "boundary tied={tied} n={n} refresh={elapsed:?} physical={} live={} runs={}",
            hits.physical,
            hits.live,
            cut.runs.len()
        );
        drop(w);
        dostoevsky_core::goos::remove_all(&root).map_err(from_io)?;
    }
    Ok(())
}

#[test]
fn delta_buffered_visibility_merge_replay() -> Result<()> {
    let root = temp_store_dir("buffer");
    let c = Context::background();
    let mut b = SegmentWriter::open(&root, &c)?.into_buffered_live(&c)?;
    b.publish_batch(&c, vec![put("a", "blue alpha", 3), put("a", "blue beta", 3)])?;
    let pin = b.snapshot()?;
    assert_eq!(pin.search(&c, &["blue"], "", 5)?.results.len(), 2);
    assert_eq!(LiveCut::load(&root.join(REL))?.head.count, 0);
    b.publish_batch(&c, vec![put("a", "blue alpha", 3)])?;
    assert_eq!(b.snapshot()?.head.count, 2);
    b.publish_batch(&c, vec![put("b", "---\nsupersedes_offset: 0\n---\nred", 4)])?;
    b.publish_batch(&c, vec![put("b", "---\nsupersedes_offset: 1\n---\nstale", 1)])?;
    b.publish_batch(&c, vec![put("a", "blue late", 2)])?;
    assert_eq!(b.snapshot()?.term_counts(b"blue")?.live, 0);
    b.flush()?;
    for i in 0..18 {
        b.publish_batch(&c, vec![put("a", &format!("blue item{i}"), 4 + i)])?;
        let before = b.snapshot()?;
        assert_eq!(before.term_counts(b"blue")?.live, 1);
        assert_eq!(before.search(&c, &["blue"], "", 3)?.results[0].order, 4 + i);
        b.flush()?;
        let cold = LiveCut::load(&root.join(REL))?;
        assert_eq!(cold.term_counts(b"blue")?, before.term_counts(b"blue")?);
    }
    assert_eq!(pin.search(&c, &["blue"], "", 5)?.results.len(), 2);
    b.publish_batch(&c, vec![put("a", "green", 100)])?;
    drop(b);
    let w = SegmentWriter::open(&root, &c)?;
    let cut = w.delta_snapshot(&c)?;
    assert_eq!(cut.term_counts(b"blue")?.live, 0);
    assert_eq!(cut.term_counts(b"green")?.live, 1);
    assert!(w.purge_live_term(&c, &cut, b"blue")?);
    assert_eq!(w.delta_snapshot(&c)?.term_counts(b"blue")?, Counts::default());
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn delta_buffered_child() -> Result<()> {
    let Some(dir) = std::env::var_os("BUFFER_CHILD") else {
        return Ok(());
    };
    let c = Context::background();
    let mut b = SegmentWriter::open(Path::new(&dir), &c)?.into_buffered_live(&c)?;
    b.publish_batch(&c, vec![put("later", "unflushed", 1)])?;
    assert_eq!(b.snapshot()?.term_counts(b"unflushed")?.live, 1);
    std::process::Command::new("kill")
        .args(["-9", &std::process::id().to_string()])
        .status()
        .unwrap();
    panic!("kill missed")
}
#[test]
fn delta_buffered_crash_recovery() -> Result<()> {
    use std::os::unix::process::ExitStatusExt;
    let root = temp_store_dir("buffer-crash");
    let c = Context::background();
    let mut b = SegmentWriter::open(&root, &c)?.into_buffered_live(&c)?;
    b.publish_batch(&c, vec![put("early", "before", 1)])?;
    b.flush()?;
    drop(b);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["delta_buffered_child", "--nocapture"])
        .env("BUFFER_CHILD", &root)
        .status()
        .unwrap();
    assert_eq!(status.signal(), Some(9));
    assert_eq!(LiveCut::load(&root.join(REL))?.head.count, 1);
    let b = SegmentWriter::open(&root, &c)?.into_buffered_live(&c)?;
    assert_eq!(b.snapshot()?.term_counts(b"unflushed")?.live, 1);
    drop(b);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn leveled_forward_restart_and_fenced_retractions() -> Result<()> {
    for hinted in [false, true] {
        level_restarts(hinted)?
    }
    Ok(())
}
#[cfg(test)]
fn level_restarts(hinted: bool) -> Result<()> {
    let open = |w: SegmentWriter, c: &Context| {
        if hinted {
            w.into_hinted_live(c)
        } else {
            w.into_leveled_live(c)
        }
    };
    let root = temp_store_dir("level-crash");
    let c = Context::background();
    let mut b = open(SegmentWriter::open(&root, &c)?, &c)?;
    b.publish_batch(&c, vec![put("a", "ties blue", 3), put("a", "ties green", 3)])?;
    b.flush()?;
    let pin = b.snapshot()?;
    for i in 0..16 {
        b.publish_batch(
            &c,
            vec![put(
                "a",
                &format!("---\nsupersedes_offset: {i}\n---\nstale revision{i}"),
                2,
            )],
        )?;
        b.flush()?;
        if i == 0 {
            assert_eq!(b.snapshot()?.term_counts(b"ties")?.live, 1)
        }
    }
    assert_eq!(pin.search(&c, &["ties"], "", 5)?.results.len(), 2);
    assert_eq!(b.snapshot()?.term_counts(b"ties")?.live, 0);
    drop(b);
    restart_both(&root, 18)?;
    let mut w = open(SegmentWriter::open(&root, &c)?, &c)?;
    w.publish_batch(&c, vec![put("a", "stillfenced", 2)])?;
    w.flush()?;
    assert_eq!(w.snapshot()?.term_counts(b"stillfenced")?.live, 0);
    assert_eq!(pin.search(&c, &["ties"], "", 5)?.results.len(), 2);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn stream_preserves_cuts_and_managed_recovery() -> Result<()> {
    let root = temp_store_dir("stream14");
    let c = Context::background();
    let mut w = SegmentWriter::open(&root, &c)?.into_managed_live(&c)?;
    let wave = |order: u64| {
        (0..4).map(move |j| {
            (0..512)
                .map(|i| {
                    let n = j * 512 + i;
                    put(&format!("key{n}"), &format!("wave{order} item{n}"), order)
                })
                .collect::<Vec<_>>()
        })
    };
    w.publish_stream(&c, wave(1))?;
    let old = w.snapshot()?;
    w.publish_stream(&c, wave(2))?;
    assert_eq!(old.term_counts(b"wave1")?.live, 2048);
    assert_eq!(w.snapshot()?.term_counts(b"wave1")?.live, 0);
    assert_eq!(w.snapshot()?.term_counts(b"wave2")?.live, 2048);
    drop(w);
    restart_both(&root, 4096)?;
    let w = SegmentWriter::open(&root, &c)?.into_managed_live(&c)?;
    assert_eq!(w.snapshot()?.term_counts(b"wave2")?.live, 2048);
    assert_eq!(old.search(&c, &["wave1"], "", 2)?.results.len(), 2);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn overlap_duplicate_reopens_at_durable_prefix() -> Result<()> {
    let root = temp_store_dir("duplicate14");
    let c = Context::background();
    let mut w = SegmentWriter::open(&root, &c)?.into_hinted_live(&c)?;
    let one = || vec![put("key", "unique text", 1)];
    w.publish_stream(&c, std::iter::once(one()))?;
    assert!(w
        .publish_stream(&c, [one(), vec![put("two", "later", 2)]].into_iter())
        .is_err());
    assert!(w.snapshot().is_err());
    drop(w);
    let w = SegmentWriter::open(&root, &c)?.into_hinted_live(&c)?;
    assert_eq!(w.snapshot()?.term_counts(b"unique")?.live, 1);
    assert_eq!(w.snapshot()?.term_counts(b"later")?.live, 0);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn stream_rejects_oversized_batch_before_publication() -> Result<()> {
    let root = temp_store_dir("stream-bound15");
    let c = Context::background();
    let mut writer = SegmentWriter::open(&root, &c)?.into_hinted_live(&c)?;
    let batch = (0..1025).map(|i| put(&format!("key{i}"), "batch", 1)).collect();
    assert!(writer.publish_stream(&c, std::iter::once(batch)).is_err());
    drop(writer);
    let reopened = SegmentWriter::open(&root, &c)?.into_hinted_live(&c)?;
    assert_eq!(reopened.snapshot()?.term_counts(b"batch")?.live, 0);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn accounted_overlap_and_ambiguous_sync_poison() -> Result<()> {
    let root = temp_store_dir("sync18");
    let ctx = Context::background();
    let mut w = SegmentWriter::open(&root, &ctx)?
        .into_managed_live(&ctx)?
        .with_frame_accounting()?;
    for i in 1..=3 {
        w.publish_batch(&ctx, vec![put("key", &format!("shared v{i}"), i)])?;
        w.flush()?;
    }
    let pin = w.snapshot()?;
    assert!(w.schedule_posting_settlement()?);
    w.publish_batch(&ctx, vec![put("key", "shared v4", 4)])?;
    w.flush_checked_debt()?;
    let now = w.snapshot()?;
    assert_eq!(now.term_counts(b"shared")?.live, 1);
    assert_eq!(now.term_counts(b"v3")?.physical, 0);
    assert_eq!(pin.term_counts(b"v3")?.live, 1);
    w.publish_batch(&ctx, vec![put("key", "shared v5", 5)])?;
    fs::write(root.join(REL).join("test-sync-failure"), []).unwrap();
    assert!(w.flush().is_err());
    assert!(w.snapshot().is_err());
    assert!(w.publish_batch(&ctx, vec![put("key", "shared v6", 6)]).is_err());
    assert!(w.flush().is_err());
    drop(w);
    fs::remove_file(root.join(REL).join("test-sync-failure")).unwrap();
    let w = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
    assert_eq!(w.snapshot()?.head.count, 5);
    assert_eq!(w.snapshot()?.term_counts(b"v5")?.live, 1);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn accounted_partial_rebase_replays_authoritative_journal() -> Result<()> {
    use std::os::unix::process::ExitStatusExt;
    let root = temp_store_dir("rebase18");
    let ctx = Context::background();
    let mut w = SegmentWriter::open(&root, &ctx)?
        .into_managed_live(&ctx)?
        .with_frame_accounting()?;
    w.publish_batch(&ctx, vec![put("first", "first", 1)])?;
    w.flush()?;
    drop(w);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["delta_crash_child", "--nocapture"])
        .env("DELTA_CHILD_CRASH", "rebase")
        .env("DELTA_CHILD_DIR", &root)
        .status()
        .unwrap();
    assert_eq!(status.signal(), Some(9));
    assert_eq!(LiveCut::load(&root.join(REL))?.head.count, 1);
    let w = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
    assert_eq!(w.snapshot()?.term_counts(b"crashtokenrebase")?.live, 1);
    assert_eq!(w.snapshot()?.head.count, 2);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn accounted_ties_cross_key_retractions_and_zero_live() -> Result<()> {
    let root = temp_store_dir("tie-debit18");
    let c = Context::background();
    let mut b = SegmentWriter::open(&root, &c)?
        .into_managed_live(&c)?
        .with_frame_accounting()?;
    b.publish_batch(
        &c,
        vec![
            put("a", "alpha first", 3),
            put("a", "alpha second", 3),
            put("b", "keeper", 9),
        ],
    )?;
    b.flush()?;
    let before = b.snapshot()?;
    assert_eq!(before.term_counts(b"alpha")?.live, 2);
    for i in [0, 0, 1] {
        let count = b.snapshot()?.head.count;
        b.publish_batch(
            &c,
            vec![put("b", &format!("---\nsupersedes_offset: {i}\n---\nloser{count}"), 1)],
        )?;
        assert_eq!(b.snapshot()?.term_counts(b"alpha")?.live, 1 - i);
    }
    b.publish_batch(&c, vec![put("a", "retry", 2)])?;
    b.flush_checked_debt()?;
    let now = LiveCut::load(&root.join(REL))?;
    assert_eq!(now.term_counts(b"retry")?, Counts::default());
    assert_eq!(now.term_counts(b"alpha")?, Counts::default());
    let f = now.forward.as_ref().unwrap();
    assert_eq!(f.totals().1, f.get(2)?.unwrap().len() as u64 + 16);
    assert_eq!(before.search(&c, &["alpha"], "", 4)?.results.len(), 2);
    drop(b);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn semantic_prefix_rotation_reopens_and_keeps_old_reader() -> Result<()> {
    let root = temp_store_dir("rotation19");
    let ctx = Context::background();
    let mut w = SegmentWriter::open(&root, &ctx)?
        .into_managed_live(&ctx)?
        .with_semantic_edits()?
        .with_background_keys()?;
    w.publish_batch(&ctx, vec![put("a", "common old", 1)])?;
    w.flush()?;
    let pinned = w.snapshot()?;
    let mut bases = std::collections::BTreeSet::new();
    for i in 2..=40 {
        w.publish_batch(&ctx, vec![put("a", &format!("common v{i}"), i)])?;
        w.flush_slack_debt()?;
        let r = LiveCut::load(&root.join(REL))?;
        assert_eq!(r.head.count, i);
        assert_eq!(r.search(&ctx, &["common"], "", 2)?.results[0].order, i);
        let b = fs::read(root.join(REL).join("DELTA")).unwrap();
        bases.insert(number(&b[48..56])?);
    }
    assert!(bases.len() > 1);
    assert_eq!(pinned.search(&ctx, &["common"], "", 2)?.results[0].order, 1);
    drop(w);
    let mut w = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
    w.publish_batch(&ctx, vec![put("a", "common next", 41)])?;
    w.flush_slack_debt()?;
    assert_eq!(LiveCut::load(&root.join(REL))?.head.count, 41);
    drop(pinned);
    drop(w);
    restart_both(&root, 41)?;
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn settled_prefix_accepts_suffix_removing_older_offset() -> Result<()> {
    let root = temp_store_dir("prefix20");
    let ctx = Context::background();
    let mut w = SegmentWriter::open(&root, &ctx)?
        .into_managed_live(&ctx)?
        .with_semantic_edits()?;
    w.publish_batch(&ctx, vec![put("x", "shared old", 1), put("y", "shared kept", 1)])?;
    w.flush()?;
    let pin = w.snapshot()?;
    assert!(w.schedule_posting_settlement()?);
    w.publish_batch(&ctx, vec![put("x", "replacement", 2)])?;
    w.flush_slack_debt()?;
    let current = LiveCut::load(&root.join(REL))?;
    assert_eq!(pin.term_counts(b"shared")?, Counts { physical: 2, live: 2 });
    assert_eq!(current.term_counts(b"shared")?, Counts { physical: 2, live: 1 });
    assert_eq!(current.search(&ctx, &["old"], "", 2)?.results.len(), 0);
    assert_eq!(current.search(&ctx, &["kept"], "", 2)?.results.len(), 1);
    drop(w);
    drop(pin);
    drop(current);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
