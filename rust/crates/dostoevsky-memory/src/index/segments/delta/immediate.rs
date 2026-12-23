//! Benchmark-only immediate post-commit dispatch. Fresh records only.
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
const SOFT: u64 = 65_536;
const HARD: u64 = 262_144;
// Counts are exclusive. These are replay hints only, never retention authority.
struct Progress {
    live: AtomicU64,
    history: AtomicU64,
    poison: AtomicBool,
}
impl Progress {
    fn floor(&self) -> u64 {
        self.live
            .load(Ordering::Acquire)
            .min(self.history.load(Ordering::Acquire))
    }
    fn check(&self) -> Result<()> {
        if self.poison.load(Ordering::Acquire) {
            Err(bad())
        } else {
            Ok(())
        }
    }
}
struct Exit<'a>(&'a Progress, bool);
impl Drop for Exit<'_> {
    fn drop(&mut self) {
        if !self.1 {
            self.0.poison.store(true, Ordering::Release);
        }
    }
}

use std::{
    sync::mpsc::sync_channel,
    time::{Duration, Instant},
};
fn crash_probe(phase: &str) {
    if std::env::var("V21_CRASH").as_deref() == Ok(phase) {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        // Only a subprocess with the explicit test environment enters here.
        unsafe {
            kill(std::process::id() as i32, 9);
        }
        panic!("SIGKILL failed");
    }
}
struct Packet {
    slot: usize,
    verified: Option<verified::VerifiedBatch>,
    records: Vec<Record>,
    hints: Vec<u8>,
    bytes: usize,
    chain: [u8; 32],
    barrier: Option<std::sync::mpsc::SyncSender<(u64, [u8; 32])>>,
    free: std::sync::mpsc::SyncSender<(usize, verified::VerifiedBatch)>,
}
impl Drop for Packet {
    fn drop(&mut self) {
        if let Some(mut batch) = self.verified.take() {
            if !batch.keep_records {
                self.records.clear();
            }
            batch.scratch_records = std::mem::take(&mut self.records);
            batch.clear_and_cap();
            let _ = self.free.try_send((self.slot, batch));
        }
    }
}
pub(super) fn run(
    w: &SegmentWriter,
    ctx: &Context,
    b: &mut buffered::Buffer,
    batches: impl Iterator<Item = Vec<PreparedPut>> + Send,
) -> Result<(Duration, Duration, usize)> {
    execute(
        w,
        ctx,
        b,
        batches.map(|docs| {
            move |slab| {
                let batch = verified::VerifiedBatch::prepare_reusing(slab, &docs)?;
                Ok((docs, batch))
            }
        }),
    )
}
pub(super) fn upstream(
    owner: &mut BufferedLive,
    ctx: &Context,
    ids: &[u32],
    order: u64,
) -> Result<(Duration, Duration, usize)> {
    if owner.failed {
        return Err(bad());
    }
    owner.failed = true;
    #[cfg(feature = "codec-probe")]
    let chained = std::env::var_os("CHAIN23").is_some();
    let out = execute(
        &owner.writer,
        ctx,
        &mut owner.buffer,
        ids.chunks(1024).map(|keys| {
            move |slab| {
                #[cfg(feature = "codec-probe")]
                if chained && std::env::var_os("ARENA24").is_some() {
                    return verified::VerifiedBatch::arena_fixture(slab, keys, order);
                }
                #[cfg(feature = "codec-probe")]
                if chained {
                    return verified::VerifiedBatch::sealed_fixture(slab, keys, order);
                }
                verified::VerifiedBatch::fixture(slab, keys, order)
            }
        }),
    )?;
    owner.failed = false;
    Ok(out)
}
#[cfg(feature = "codec-probe")]
pub(super) fn prebuilt25(
    owner: &mut BufferedLive,
    ctx: &Context,
    inputs: &[verified::Raw25],
    order: u64,
) -> Result<(Duration, Duration, usize)> {
    if owner.failed {
        return Err(bad());
    }
    owner.failed = true;
    let out = execute(
        &owner.writer,
        ctx,
        &mut owner.buffer,
        inputs
            .chunks(1024)
            .map(|chunk| move |slab| verified::VerifiedBatch::prepare25(slab, chunk, order)),
    )?;
    owner.failed = false;
    Ok(out)
}
type Slab = verified::VerifiedBatch;
fn execute<F>(
    w: &SegmentWriter,
    ctx: &Context,
    b: &mut buffered::Buffer,
    batches: impl Iterator<Item = F> + Send,
) -> Result<(Duration, Duration, usize)>
where
    F: FnOnce(Slab) -> Result<(Vec<PreparedPut>, Slab)>,
{
    let start = Snapshot {
        count: b.view.head.count,
        chain: b.view.head.chain,
    };
    {
        let v = w.view.read().unwrap();
        v.check(&w.node)?;
        if v.head.count != start.count || v.head.chain != start.chain {
            return Err(bad());
        }
    }
    let direct = cfg!(feature = "codec-probe") && std::env::var_os("DIRECT22").is_some();
    let split = std::env::var_os("SPLIT22").is_some();
    let progress = Progress {
        live: AtomicU64::new(b.durable_count()),
        history: AtomicU64::new(if split {
            super::super::open(&w.node, w.root.parent().and_then(Path::parent).ok_or_else(bad)?)?
                .map_or(0, |v| v.head.count)
        } else {
            start.count
        }),
        poison: AtomicBool::new(false),
    };
    let progress = &progress;
    let target = &mut *b;
    let ((published, count), projected) = std::thread::scope(|scope| -> Result<_> {
        let (tx, rx) = sync_channel::<Arc<Packet>>(if std::env::var_os("TWO23").is_some() { 2 } else { 1 });
        let (free, credits) = sync_channel(4);
        for i in 0..4 {
            free.send((i, verified::VerifiedBatch::slab())).map_err(|_| bad())?;
        }
        let depth = if std::env::var_os("READY25").is_some() { 2 } else { 1 };
        let (ready, prepared) = sync_channel(depth);
        let producer = scope.spawn(move || -> Result<()> {
            let mut wait = Duration::ZERO;
            let cpu=multiget::cpu25();
            let wall=Instant::now();
            let mut queue=Duration::ZERO;
            let mut prep = Duration::ZERO;
            for make in batches {
                let t = Instant::now();
                let (slot, slab) = credits.recv().map_err(|_| bad())?;
                wait += t.elapsed();
                let t = Instant::now();
                let (docs, batch) = make(slab)?;
                prep += t.elapsed();
                let t=Instant::now();
                ready.send((slot, docs, batch)).map_err(|_| bad())?;
                queue+=t.elapsed();
            }
            eprintln!("slab_pool_wait_ns={} ready_queue_wait_ns={} prep_ns={} producer_cpu_ns={} producer_wall_ns={} ready_depth={}",wait.as_nanos(),queue.as_nanos(),prep.as_nanos(),multiget::cpu25()-cpu,wall.elapsed().as_nanos(),depth);
            eprintln!(
                "producer_slab_wait_ms={:.3} producer_prep_ms={:.3}",
                wait.as_secs_f64() * 1e3,
                prep.as_secs_f64() * 1e3
            );
            Ok(())
        });
        let consumer = move || -> Result<Duration> {
            let cpu25 = multiget::cpu25();
            let mut exit = Exit(progress, false);
            let b = target;
            let mut trace = buffered::Slots::default();
            let mut idle = Instant::now();
            let mut elapsed = Duration::ZERO;
            for packet in rx {
                progress.check()?;
                let before = trace.begin(idle, packet.slot);
                if std::env::var_os("FAIL_PROJECT22").is_some() {
                    return Err(bad());
                }
                let now = Instant::now();
                if b.replay + packet.bytes > 8 << 20 {
                    b.freeze(w)?;
                }
                b.apply_bound(
                    w,
                    &packet.records,
                    &packet.hints,
                    packet.bytes,
                    Some(packet.chain),
                    if direct { packet.verified.as_ref() } else { None },
                )?;
                if let Some(ack) = &packet.barrier {
                    let cut = b.drain(w)?;
                    crash_probe("after_live_cut");
                    ack.send((cut.head.count, cut.head.chain)).map_err(|_| bad())?;
                }
                if split {
                    if progress
                        .history
                        .load(Ordering::Acquire)
                        .saturating_sub(b.durable_count())
                        >= SOFT
                    {
                        b.request_rotation(w)?;
                    }
                    progress.live.store(b.durable_count(), Ordering::Release);
                }
                drop(packet);
                elapsed += now.elapsed();
                trace.end(before, now.elapsed());
                idle = Instant::now();
            }
            exit.1 = true;
            eprintln!("projector_cpu_ns={}", multiget::cpu25() - cpu25);
            let leaves = store::LEAVES.with(|v| *v.borrow());
            let traffic = store::TRAFFIC.with(|v| v.get());
            eprintln!(
                "ordered_loads={} ordered_bytes={} state_loads={} forward_loads={}",
                leaves[0], leaves[1], traffic[0], traffic[1]
            );
            trace.emit();
            Ok(elapsed)
        };
        let publisher = scope.spawn(move || -> Result<_> {
            let cpu25=multiget::cpu25();
            let mut exit = Exit(progress, false);
            let mut job = w.worker.lock().unwrap();
            let mut head = start;
            let mut work = Duration::ZERO;
            let mut wait = Duration::ZERO;
            let mut sends = Duration::ZERO;
            let asynchronous=split && std::env::var_os("ASYNC24").is_some();
            let mut pending=None;
            let mut worst = (Duration::ZERO, 0);
            #[cfg(feature = "codec-probe")]
            let mut slots = [dostoevsky_core::segmented_node::CommitSlot::Duplicate(-1); 1024];
            let mut times = [Duration::ZERO; 6];
            let mut recv = Instant::now();
            for (batch_number,(slot, items, mut batch)) in prepared.into_iter().enumerate() {
                progress.check()?;
                wait += recv.elapsed();
                #[cfg(feature = "codec-probe")]
                let sealed = std::mem::take(&mut batch.sealed);
                #[cfg(feature = "codec-probe")]
                let has_seal = !sealed.is_empty() || !batch.arena.is_empty();
                #[cfg(not(feature = "codec-probe"))]
                let has_seal = false;
                if has_seal && (!direct || !items.is_empty()) {
                    return Err(bad());
                }
                if items.is_empty() && !has_seal {
                    free.send((slot, batch)).map_err(|_| bad())?;
                    recv = Instant::now();
                    continue;
                }
                let now = Instant::now();
                if job.flush.as_ref().is_none_or(|j| j.is_finished()) {
                    w.join(&mut job)?
                } else {
                    w.compact(&mut job, false)?
                }
                w.replay(ctx, &mut job)?;
                let bytes = items.iter().try_fold(0usize, |sum, p| {
                    sum.checked_add(
                        128 + p.0.key.len() + p.0.id.len() + p.0.value.as_ref().map_or(0, Vec::len),
                    )
                    .ok_or_else(limit)
                })?;
                #[cfg(feature = "codec-probe")]
                let bytes = sealed.iter().try_fold(bytes, |sum, p| {
                    let m = p.message();
                    sum.checked_add(128 + m.key.len() + m.id.len() + m.value.as_ref().map_or(0, Vec::len))
                        .ok_or_else(limit)
                })?;
                #[cfg(feature="codec-probe")]
                let bytes=bytes+batch.arena.arena_len()+128*batch.arena.len();
                if bytes > 8 << 20 {
                    return Err(limit());
                }
                times[0] += now.elapsed();
                let phase = Instant::now();
                let records = if direct {
                    #[cfg(feature = "codec-probe")]
                    {
                        if !batch.arena.is_empty(){
                            let dst=&mut slots[..batch.arena.len()];
                            let mut chains=[[0;32];1024];
                            let hashes=&mut chains[..dst.len()];
                            times[1]+=phase.elapsed();
                            let summary=stage!(0,w.node.publish_arena(ctx,(head.count,head.chain),TOPIC,&batch.arena,dst,hashes)?);
                            crash_probe("after_wal");
                            let phase=Instant::now();
                            let rows=batch.bind_arena(dst,&head,hashes)?;
                            if summary.new_head!=head.count+rows.len() as u64 || summary.committed_chain!=batch.chain{return Err(bad())}
                            times[2]+=phase.elapsed();
                            rows
                        } else if has_seal {
                            let dst = &mut slots[..sealed.len()];
                            let mut chains = [[0u8; 32]; 1024];
                            let hashes = &mut chains[..sealed.len()];
                            times[1] += phase.elapsed();
                            let summary = stage!(0, w.node.publish_chained(
                                ctx, (head.count, head.chain), &sealed, dst, hashes
                            )?);
                            crash_probe("after_wal");
                            let phase = Instant::now();
                            let rows = batch.bind_rows(sealed, dst, &head, Some(hashes))?;
                            if summary.new_head != head.count + rows.len() as u64
                                || summary.committed_chain != batch.chain
                            {
                                return Err(bad());
                            }
                            times[2] += phase.elapsed();
                            rows
                        } else {
                            let publications = items
                                .into_iter()
                                .map(|p| Publication {
                                    topic: TOPIC.into(),
                                    message: p.0,
                                })
                                .collect::<Vec<_>>();
                            let dst = &mut slots[..publications.len()];
                            times[1] += phase.elapsed();
                            stage!(0, w.node.publish_verified_slice(ctx, &publications, dst)?);
                            crash_probe("after_wal");
                            let phase = Instant::now();
                            let rows = batch.positional(publications, dst, &head)?;
                            times[2] += phase.elapsed();
                            rows
                        }
                        }
                    #[cfg(not(feature = "codec-probe"))]
                    unreachable!()
                } else {
                    let publications = items
                        .iter()
                        .map(|p| Publication {
                            topic: TOPIC.into(),
                            message: p.0.clone(),
                        })
                        .collect::<Vec<_>>();
                    times[1] += phase.elapsed();
                    let receipt = stage!(0, w.node.publish_batch(ctx, &publications)?);
                    crash_probe("after_wal");
                    let phase = Instant::now();
                    batch.bind(&items, &receipt, &head)?;
                    let mut next = head.count;
                    let mut records = Vec::with_capacity(receipt.len());
                    for record in receipt {
                        if record.offset < next as i64 {
                            continue;
                        }
                        if record.offset != next as i64 {
                            return Err(bad());
                        }
                        next += 1;
                        records.push(record);
                    }
                    times[2] += phase.elapsed();
                    records
                };
                if records.is_empty() {
                    batch.clear_and_cap();
                    free.send((slot, batch)).map_err(|_| bad())?;
                    work += now.elapsed();
                    recv = Instant::now();
                    continue;
                }
                let phase = Instant::now();
                let hints = if direct {
                    Vec::new()
                } else {
                    batch.projector_hints(&records, &head)?
                };
                times[3] += phase.elapsed();
                let phase = Instant::now();
                let end = head.count + records.len() as u64;
                let chain = batch.chain;
                if let Ok(window) = w.node.pin_window(
                    ctx,
                    &Partition::new(TOPIC, 0),
                    head.count as i64,
                    end as i64,
                ) {
                    let mut recent = w.recent.write().unwrap();
                    recent.insert(0, Arc::new(window));
                    recent.truncate(2);
                }
                if !job.publishing {
                    if let Some(cut)=pending.take(){progress.history.store(cut,Ordering::Release)}
                }
                let delta = w.node.segmented_bytes()?.saturating_sub(
                    w.stats
                        .last_checkpoint
                        .load(std::sync::atomic::Ordering::Relaxed),
                );
                // Leave room for one full next admission, even if both roots lag equally.
                let hard = split && end.saturating_sub(progress.floor()) >= HARD - 1024;
                let checkpoint = hard || (pending.is_none() && ((split
                        && progress
                            .live
                            .load(Ordering::Acquire)
                            .saturating_sub(progress.history.load(Ordering::Acquire))
                            >= SOFT)
                    || checkpoint_due(delta, w.clock.lock().unwrap().elapsed())
                    || std::env::var_os("V21_FORCE_CHECKPOINT").is_some()));
                let (barrier, confirmed) = if hard || (!split && checkpoint) {
                    let (tx, rx) = sync_channel(1);
                    (Some(tx), Some(rx))
                } else {
                    (None, None)
                };
                let packet = Arc::new(Packet {
                    slot,
                    verified: Some(batch),
                    records,
                    hints,
                    bytes,
                    chain,
                    barrier,
                    free: free.clone(),
                });
                times[4] += phase.elapsed();
                work += now.elapsed();
                let send = Instant::now();
                tx.send(Arc::clone(&packet)).map_err(|_| bad())?;
                crash_probe("after_send");
                sends += send.elapsed();
                let apply = Instant::now();
                if std::env::var_os("V21_OLD_HISTORY").is_some() {
                    stage!(1, w.apply(&packet.records, &mut job, true)?);
                } else {
                    stage!(
                        1,
                        packet.verified.as_ref().ok_or_else(bad)?.apply_history(
                            w,
                            &mut job,
                            &packet.records
                        )?
                    );
                }
                work += apply.elapsed();
                crash_probe("after_history");
                // An errored consumer must disconnect its acknowledgement channel.
                drop(packet);
                if checkpoint {
                    let checkpoint = Instant::now();
                    if let Some(ack) = confirmed {
                        if ack.recv().map_err(|_| bad())? != (end, chain) {
                            return Err(bad());
                        }
                    }
                    times[5] += checkpoint.elapsed();
                    if asynchronous && !hard && !w.view.read().unwrap().active.is_empty() {
                        stage!(2,w.freeze_mode(&mut job,true)?);
                        pending=Some(end);
                    } else {
                        stage!(2, w.finish_checkpoint(&mut job)?);
                        pending=None;
                        progress.history.store(end, Ordering::Release);
                        crash_probe("after_checkpoint");
                    }
                    eprintln!("cp24 {} {} {}",batch_number+1,end,checkpoint.elapsed().as_nanos());
                    work += checkpoint.elapsed();
                }
                worst = worst.max((now.elapsed(), head.count));
                head.count = end;
                head.chain = chain;
                recv = Instant::now();
            }
            if let Some(cut)=pending{
                let join=Instant::now();
                w.join(&mut job)?;
                progress.history.store(cut,Ordering::Release);
                work+=join.elapsed();
            }
            let [a, b, c, d, e, f] = times.map(|t| t.as_secs_f64() * 1e3);
            eprintln!("maintenance_ms={a:.3} publications_ms={b:.3} bind_validate_ms={c:.3} hints_ms={d:.3} routing_packet_ms={e:.3} ack_ms={f:.3}");
            eprintln!("publish_work_ms={:.3} recycle_wait_ms={:.3} handoff_send_wait_ms={:.3} worst_batch_ms={:.3} worst_offset={}",work.as_secs_f64()*1e3,wait.as_secs_f64()*1e3,sends.as_secs_f64()*1e3,worst.0.as_secs_f64()*1e3,worst.1);
            #[cfg(feature = "codec-probe")]
            {
                let (calls, sync) = dostoevsky_core::sync::journal_probe();
                let (rt, rm, rn) = dostoevsky_core::sync::ROUTE_NS.get();
                let ms = |x: u64| x as f64 / 1e6;
                let s = STAGES.with(|x| *x.borrow());
                eprintln!("wal_append_ms={:.3} wal_fsync_ms={:.3} syncs={calls} route_ms={:.3} largest_route_ms={:.3} largest_route_rows={rn} hist_apply_ms={:.3} hist_merge_wait_ms={:.3} hist_flush_wait_ms={:.3} checkpoint_ms={:.3}",ms(s[0].saturating_sub(sync)),ms(sync),ms(rt),ms(rm),ms(s[1]),ms(s[9]),ms(s[8]),ms(s[2]));
            }
            exit.1 = true;
            eprintln!("publisher_cpu_ns={}",multiget::cpu25()-cpu25);
            Ok((work + wait, head.count))
        });
        let projected = consumer()?;
        let p = publisher.join().map_err(|_| bad())??;
        producer.join().map_err(|_| bad())??;
        Ok((p, projected))
    })?;
    let v = w.view.read().unwrap();
    if count != v.head.count || b.view.head.token() != v.head.token() {
        return Err(bad());
    }
    Ok((published, projected, 0))
}

#[test]
fn immediate_handoff_matches_reopened_projection_and_history() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("immediate21");
    let ctx = Context::background();
    let mut writer = SegmentWriter::open(&root, &ctx)?
        .into_managed_live(&ctx)?
        .with_semantic_edits()?;
    let docs = (1..=40).map(|n| vec![put("shared", &format!("common rust rust v{n}"), n)]);
    run(&writer.writer, &ctx, &mut writer.buffer, docs)?;
    writer.flush_slack_debt()?;
    let cut = writer.snapshot()?;
    assert_eq!(cut.search(&ctx, &["common"], "", 10)?.results.len(), 1);
    assert_eq!(cut.search(&ctx, &["v40"], "", 10)?.results.len(), 1);
    assert_eq!(writer.writer.search(&ctx, &["rust"], "", 50)?.results.len(), 1);
    let expected = cut.head.token();
    drop(cut);
    drop(writer);
    let reopened = SegmentWriter::open(&root, &ctx)?;
    assert_eq!(LiveCut::load(&root.join(REL))?.head.token(), expected);
    assert_eq!(reopened.search(&ctx, &["rust"], "", 50)?.results.len(), 1);
    drop(reopened);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn immediate_duplicate_preserves_contiguous_projection() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("immediate-duplicate21");
    let ctx = Context::background();
    let mut writer = SegmentWriter::open(&root, &ctx)?
        .into_managed_live(&ctx)?
        .with_semantic_edits()?;
    run(
        &writer.writer,
        &ctx,
        &mut writer.buffer,
        std::iter::once(vec![put("a", "old shared", 1)]),
    )?;
    writer.flush_slack_debt()?;
    let dup = vec![put("a", "old shared", 1), put("b", "new shared", 1)];
    run(&writer.writer, &ctx, &mut writer.buffer, std::iter::once(dup))?;
    writer.flush_slack_debt()?;
    drop(writer);
    let recovered = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
    let cut = recovered.snapshot()?;
    assert_eq!(cut.head.count, 2);
    assert_eq!(cut.search(&ctx, &["shared"], "", 10)?.results.len(), 2);
    drop(cut);
    drop(recovered);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn immediate_crash_child() -> Result<()> {
    let Some(root) = std::env::var_os("V21_CRASH_DIR") else {
        return Ok(());
    };
    let ctx = Context::background();
    let mut writer = SegmentWriter::open(Path::new(&root), &ctx)?.into_managed_live(&ctx)?;
    run(
        &writer.writer,
        &ctx,
        &mut writer.buffer,
        std::iter::once(vec![super::super::tests::put("after", "crashneedle", 1)]),
    )?;
    panic!("crash phase did not fire")
}
#[test]
fn immediate_crash_windows_replay_journal() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    use std::os::unix::process::ExitStatusExt;
    for phase in [
        "after_wal",
        "after_send",
        "after_history",
        "after_live_cut",
        "after_checkpoint",
    ] {
        let root = temp_store_dir("immediate-crash21");
        let ctx = Context::background();
        let mut w = SegmentWriter::open(&root, &ctx)?
            .into_managed_live(&ctx)?
            .with_semantic_edits()?;
        run(
            &w.writer,
            &ctx,
            &mut w.buffer,
            std::iter::once(vec![put("seed", "seedvalue", 1)]),
        )?;
        w.flush_slack_debt()?;
        drop(w);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["immediate_crash_child", "--nocapture"])
            .env("V21_CRASH", phase)
            .env("V21_FORCE_CHECKPOINT", "1")
            .env("V21_CRASH_DIR", &root)
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(9));
        let recovered = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
        let cut = recovered.snapshot()?;
        assert_eq!(cut.head.count, 2);
        assert_eq!(cut.search(&ctx, &["crashneedle"], "", 1)?.results.len(), 1);
        assert_eq!(recovered.writer.search(&ctx, &["crashneedle"], "", 1)?.results.len(), 1);
        drop(cut);
        drop(recovered);
        dostoevsky_core::goos::remove_all(&root).map_err(from_io)?;
    }
    Ok(())
}

#[test]
fn immediate_checkpoint_child() -> Result<()> {
    let Some(root) = std::env::var_os("V21_BARRIER_DIR") else {
        return Ok(());
    };
    let ctx = Context::background();
    let mut w = SegmentWriter::open(Path::new(&root), &ctx)?.into_managed_live(&ctx)?;
    let input = (1..=4).map(|n| vec![super::super::tests::put("key", &format!("barriertoken{n}"), n)]);
    run(&w.writer, &ctx, &mut w.buffer, input)?;
    let committed = LiveCut::load(&Path::new(&root).join(REL))?;
    assert_eq!(committed.head.count, 4);
    assert_eq!(committed.search(&ctx, &["barriertoken4"], "", 2)?.results.len(), 1);
    assert_eq!(w.writer.view.read().unwrap().head.token(), committed.head.token());
    Ok(())
}
#[test]
fn immediate_checkpoint_waits_for_both_cuts() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    let root = temp_store_dir("immediate-barrier21");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["immediate_checkpoint_child", "--nocapture"])
        .env("V21_BARRIER_DIR", &root)
        .env("V21_FORCE_CHECKPOINT", "1")
        .status()
        .unwrap();
    assert!(status.success());
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn packet_recycles_after_both_consumers_release() {
    let (tx, rx) = sync_channel(3);
    let packet = Arc::new(Packet {
        slot: 7,
        verified: Some(verified::VerifiedBatch::slab()),
        records: vec![],
        hints: vec![],
        bytes: 0,
        chain: [0; 32],
        barrier: None,
        free: tx,
    });
    let projector = Arc::clone(&packet);
    drop(packet);
    assert!(rx.try_recv().is_err());
    drop(projector);
    assert_eq!(rx.try_recv().unwrap().0, 7);
    assert!(rx.try_recv().is_err());
}

// Reopen the two managed projections in one pass over their union suffix.
// Counts are exclusive. Refuse an incompatible current-state projection.
fn recover_split(root: &Path, ctx: &Context) -> Result<(SegmentWriter, buffered::Buffer, u64)> {
    let w = SegmentWriter::open_inner(root, ctx, false)?;
    if w.current.lock().unwrap().is_some() {
        return Err(bad());
    }
    let mut live = buffered::Buffer::new(Arc::new(LiveCut::load(&w.root)?), true);
    let (h, hc, end) = {
        let v = w.view.read().unwrap();
        (v.head.count, v.head.chain, v.end(&w.node)?)
    };
    let (l, lc) = (live.view.head.count, live.view.head.chain);
    if l > end || (h == l && hc != lc) {
        return Err(bad());
    }
    let mut pos = h.min(l);
    let mut job = w.worker.lock().unwrap();
    while pos < end {
        let stop = if pos < h.max(l) { h.max(l) } else { end };
        let page = w.node.read_batch(
            ctx,
            &Partition::new(TOPIC, 0),
            pos as i64,
            Limits {
                records: (stop - pos).min(512) as i64,
                bytes: 2 << 20,
            },
            false,
        )?;
        let rows = &page.records;
        if rows.is_empty()
            || rows.len() as u64 > stop - pos
            || rows.iter().enumerate().any(|(i, r)| r.offset as u64 != pos + i as u64)
        {
            return Err(bad());
        }
        if pos >= h {
            w.apply(rows, &mut job, false)?;
        }
        if pos >= l {
            let bytes = rows
                .iter()
                .map(|r| 128 + r.id.len() + r.key.len() + r.value.get().map_or(0, <[u8]>::len))
                .sum::<usize>();
            if live.replay + bytes > 8 << 20 {
                live.freeze(&w)?;
            }
            live.apply_at(&w, rows, &[], bytes, None)?;
        }
        pos += rows.len() as u64;
        if pos >= h.max(l) && live.view.head.token() != w.view.read().unwrap().head.token() {
            return Err(bad());
        }
    }
    drop(job);
    Ok((w, live, pos - h.min(l)))
}
#[test]
fn split_crash_child() -> Result<()> {
    let Some(path) = std::env::var_os("SPLIT_CRASH_DIR") else {
        return Ok(());
    };
    let ctx = Context::background();
    let mut owner = SegmentWriter::open(Path::new(&path), &ctx)?.into_managed_live(&ctx)?;
    let w = &owner.writer;
    let rows = w.node.publish_batch(
        &ctx,
        &[Publication {
            topic: TOPIC.into(),
            message: super::super::tests::put("a", "aheadneedle", 1).0,
        }],
    )?;
    if std::env::var_os("LIVE_AHEAD").is_some() {
        owner.buffer.apply_at(w, &rows, &[], 200, None)?;
        owner.buffer.drain(w)?;
    } else {
        w.apply(&rows, &mut w.worker.lock().unwrap(), false)?;
        w.flush()?;
    }
    w.node.publish_batch(
        &ctx,
        &[Publication {
            topic: TOPIC.into(),
            message: super::super::tests::put("b", "tailneedle", 1).0,
        }],
    )?;
    crash_probe("split");
    panic!("expected SIGKILL")
}
#[test]
fn split_reopen_visits_union_once_and_retains_body() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    use std::os::unix::process::ExitStatusExt;
    for ahead in [false, true] {
        let root = temp_store_dir("split22");
        let ctx = Context::background();
        let mut owner = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
        owner.publish_batch(&ctx, (0..43).map(|i| put(&format!("k{i}"), "retained", 1)).collect())?;
        owner.flush()?;
        drop(owner);
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.arg("split_crash_child")
            .env("SPLIT_CRASH_DIR", &root)
            .env("V21_CRASH", "split")
            .env_remove("LIVE_AHEAD");
        if ahead {
            cmd.env("LIVE_AHEAD", "1");
        }
        assert_eq!(cmd.status().unwrap().signal(), Some(9));
        let (w, mut live, visits) = recover_split(&root, &ctx)?;
        assert_eq!(visits, 2);
        assert_eq!(live.view.head.count, 45);
        for t in ["aheadneedle", "tailneedle"] {
            assert_eq!(live.view.search(&ctx, &[t], "", 2)?.results.len(), 1);
            assert_eq!(w.search(&ctx, &[t], "", 2)?.results.len(), 1);
        }
        let id = put("k42", "retained", 1).0.id;
        let got = w.node.read_at_checked(
            &ctx,
            &Partition::new(TOPIC, 0),
            45,
            &[dostoevsky_core::segmented_node::DocumentLocator {
                offset: 42,
                expected_id: &id,
            }],
        )?;
        assert_eq!(got[0].value.get(), Some(b"doc\0retained".as_slice()));
        live.drain(&w)?;
        w.flush()?;
        drop(live);
        drop(w);
        let (_, _, visits) = recover_split(&root, &ctx)?;
        assert_eq!(visits, 0);
        dostoevsky_core::goos::remove_all(&root).map_err(from_io)?;
    }
    Ok(())
}
#[test]
fn poisoned_owner_child() -> Result<()> {
    if std::env::var_os("FAIL_PROJECT22").is_none() {
        return Ok(());
    }
    use super::super::super::tests::temp_store_dir;
    let root = temp_store_dir("poison22");
    let ctx = Context::background();
    let mut owner = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
    assert!(upstream(&mut owner, &ctx, &[3], 4).is_err());
    assert!(owner.snapshot().is_err());
    assert!(upstream(&mut owner, &ctx, &[4], 4).is_err());
    drop(owner);
    let recovered = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
    assert_eq!(recovered.snapshot()?.head.count, 1);
    drop(recovered);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn post_commit_failure_poison_requires_reopen() {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("poisoned_owner_child")
        .env("FAIL_PROJECT22", "1")
        .env("V21_FORCE_CHECKPOINT", "1")
        .env_remove("SPLIT22")
        .spawn()
        .unwrap();
    for _ in 0..500 {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("publisher did not release its own ack sender");
}

#[cfg(feature = "codec-probe")]
#[test]
fn chained_crash_child() -> Result<()> {
    let Some(path) = std::env::var_os("CHAIN_CRASH_DIR") else {
        return Ok(());
    };
    let ctx = Context::background();
    let mut owner = SegmentWriter::open(Path::new(&path), &ctx)?.into_managed_live(&ctx)?;
    upstream(&mut owner, &ctx, &[1, 1, 2], 3)?;
    panic!("expected SIGKILL")
}
#[cfg(feature = "codec-probe")]
#[test]
fn chained_replay_after_sync_before_dispatch() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use std::os::unix::process::ExitStatusExt;
    let root = temp_store_dir("chain23");
    let ctx = Context::background();
    let mut owner = SegmentWriter::open(&root, &ctx)?.into_managed_live(&ctx)?;
    owner.publish_batch(&ctx, vec![super::super::tests::put("seed", "seed", 1)])?;
    owner.flush()?;
    drop(owner);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("chained_crash_child")
        .env("CHAIN_CRASH_DIR", &root)
        .env("V21_CRASH", "after_wal")
        .env("DIRECT22", "1")
        .env("SPLIT22", "1")
        .env("CHAIN23", "1")
        .status()
        .unwrap();
    assert_eq!(status.signal(), Some(9));
    let (w, mut live, n) = recover_split(&root, &ctx)?;
    assert_eq!(n, 2);
    assert_eq!(live.view.head.count, 3);
    for t in ["item1", "item2"] {
        assert_eq!(live.view.search(&ctx, &[t], "", 2)?.results.len(), 1);
        assert_eq!(w.search(&ctx, &[t], "", 2)?.results.len(), 1);
    }
    live.drain(&w)?;
    w.flush()?;
    drop(live);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn frozen_manifest_joins_before_reuse_and_replays_suffix() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let ctx = Context::background();
    for fail in [false, true] {
        let root = temp_store_dir("frozen24");
        let w = SegmentWriter::open(&root, &ctx)?;
        w.publish_batch(&ctx, vec![put("first", "opening", 1)])?;
        w.flush()?;
        w.publish_batch(&ctx, vec![put("second", "middle", 1)])?;
        let mut job = w.worker.lock().unwrap();
        if fail {
            fs::write(w.root.join("test-checkpoint-failure"), []).map_err(from_io)?
        }
        w.freeze_mode(&mut job, true)?;
        assert!(job.publishing);
        let rows = w.node.publish_batch(
            &ctx,
            &[Publication {
                topic: TOPIC.into(),
                message: put("third", "trailing", 1).0,
            }],
        )?;
        assert_eq!(rows[0].offset, 2);
        assert_eq!(w.join(&mut job).is_err(), fail);
        if fail {
            fs::remove_file(w.root.join("test-checkpoint-failure")).map_err(from_io)?;
        }
        drop(job);
        drop(w);
        let w = SegmentWriter::open(&root, &ctx)?;
        for term in ["opening", "middle", "trailing"] {
            assert_eq!(w.search(&ctx, &[term], "", 3)?.results.len(), 1);
        }
        assert_eq!(w.view.read().unwrap().head.count, 3);
        drop(w);
        dostoevsky_core::goos::remove_all(&root).map_err(from_io)?;
    }
    Ok(())
}
