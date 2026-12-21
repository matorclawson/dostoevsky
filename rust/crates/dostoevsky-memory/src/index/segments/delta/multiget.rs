//! Bounded persistent workers resolve immutable rows only. Every response is
//! consumed in submission order before the writer applies visibility effects.
use super::*;
use std::sync::{
    mpsc::{sync_channel, SyncSender},
    OnceLock,
};
type Job = Box<dyn FnOnce() + Send>;
struct Pool(Vec<SyncSender<Job>>);
static POOL: OnceLock<Option<Pool>> = OnceLock::new();
fn width() -> usize {
    #[cfg(test)]
    if std::env::var("PIPE_WIDTH").as_deref() == Ok("3") {
        return 3;
    }
    if cfg!(feature = "live-three-readers") {
        3
    } else {
        4
    }
}
fn participants() -> usize {
    let n = width();
    #[cfg(test)]
    if n == 3 && std::env::var_os("OWNER23").is_some() {
        return 4;
    }
    n
}
fn pool() -> Option<&'static Pool> {
    POOL.get_or_init(|| {
        let mut senders = vec![];
        for i in 0..width() {
            let (tx, rx) = sync_channel::<Job>(1);
            std::thread::Builder::new()
                .name(format!("live-read-{i}"))
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        job()
                    }
                })
                .ok()?;
            senders.push(tx);
        }
        Some(Pool(senders))
    })
    .as_ref()
}
#[cfg(test)]
fn reset() {
    pipeline::DIAG.with(|x| x.take());
    store::LEAVES.with(|x| x.take());
    store::TRAFFIC.with(|x| x.take());
}
fn run<T: Send + 'static>(tasks: Vec<impl FnOnce() -> Result<T> + Send + 'static>) -> Result<Vec<T>> {
    let Some(pool) = pool() else {
        return tasks.into_iter().map(|f| f()).collect();
    };
    let mut replies = Vec::new();
    let coexecute = participants() > pool.0.len();
    let mut tasks = tasks.into_iter();
    let local = if coexecute { tasks.next() } else { None };
    for (i, task) in tasks.enumerate() {
        let (tx, rx) = sync_channel(1);
        pool.0[i]
            .send(Box::new(move || {
                #[cfg(test)]
                reset();
                let value = task();
                #[cfg(test)]
                let value = (
                    value,
                    pipeline::DIAG.with(|x| x.take()),
                    store::LEAVES.with(|x| x.take()),
                    store::TRAFFIC.with(|x| x.take()),
                );
                let _ = tx.send(value);
            }))
            .map_err(|_| bad())?;
        replies.push(rx);
    }
    // Dispatch peers first. Leave owner telemetry in its own TLS and drain
    // every worker reply even if shard zero failed.
    let local = local.map(|f| f());
    let peers: Vec<Result<T>> = replies
        .into_iter()
        .map(|rx| {
            let v = rx.recv().map_err(|_| bad())?;
            #[cfg(test)]
            let v = {
                let (value, d, l, t) = v;
                pipeline::measure(|a| a.merge(d));
                store::LEAVES.with(|x| {
                    for (a, b) in x.borrow_mut().iter_mut().zip(l) {
                        *a += b
                    }
                });
                store::TRAFFIC.with(|x| {
                    let mut a = x.get();
                    for (i, b) in t.into_iter().enumerate() {
                        a[i] += b
                    }
                    x.set(a)
                });
                value
            };
            v
        })
        .collect();
    local.into_iter().chain(peers).collect()
}
pub(super) fn enabled() -> bool {
    #[cfg(test)]
    if std::env::var_os("PIPE_SERIAL").is_some() {
        return false;
    }
    true
}
pub(super) fn states(
    l: &Arc<store::levels::Levels>,
    keys: Vec<Vec<u8>>,
    out: &mut FoldMap<Vec<u8>, Vec<u8>>,
) -> Result<()> {
    #[cfg(test)]
    if std::env::var_os("STEAL24").is_some() {
        let keys = Arc::new(keys);
        let cursor = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let jobs = (0..participants())
            .map(|_| {
                let keys = keys.clone();
                let cursor = cursor.clone();
                let levels = l.clone();
                move || {
                    let mut result = FoldMap::new();
                    while let Some(chunk) = claim(&keys, &cursor) {
                        levels.resolve(chunk, &mut result)?;
                    }
                    Ok(result)
                }
            })
            .collect();
        for part in run(jobs)? {
            out.extend(part)
        }
        return Ok(());
    }
    let n = keys.len().div_ceil(participants());
    let mut it = keys.into_iter();
    let jobs = (0..participants())
        .map(|_| {
            let l = l.clone();
            let part: Vec<_> = it.by_ref().take(n).collect();
            move || {
                let mut rows = FoldMap::new();
                l.resolve(&part, &mut rows)?;
                Ok(rows)
            }
        })
        .collect();
    for rows in run(jobs)? {
        out.extend(rows)
    }
    Ok(())
}
type Reads = Vec<(u64, Option<Vec<u8>>)>;
pub(super) fn forwards(cut: &LiveCut, requests: Vec<(u64, forward::Hint)>) -> Result<Reads> {
    let mut result = Vec::with_capacity(requests.len());
    let mut disk = vec![];
    for (o, h) in requests {
        if let Some(v) = cut.latest(&doc_key(o)) {
            result.push((o, (!v.is_empty()).then_some(v)))
        } else {
            disk.push((o, h))
        }
    }
    if !disk.is_empty() {
        let f = cut.forward.as_ref().ok_or_else(bad)?;
        #[cfg(test)]
        if std::env::var_os("STEAL24").is_some() {
            let requests = Arc::new(disk);
            let cursor = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let jobs = (0..participants())
                .map(|_| {
                    let requests = requests.clone();
                    let cursor = cursor.clone();
                    let f = f.clone();
                    move || {
                        let mut frame = forward::Frame::default();
                        let mut rows = Vec::new();
                        while let Some(chunk) = claim(&requests, &cursor) {
                            for &(o, h) in chunk {
                                rows.push((o, f.direct(o, h, &mut frame)?))
                            }
                        }
                        Ok(rows)
                    }
                })
                .collect();
            for rows in run(jobs)? {
                result.extend(rows)
            }
            result.sort_unstable_by_key(|x| x.0);
            return Ok(result);
        }
        let jobs = disk
            .chunks(disk.len().div_ceil(participants()))
            .map(|chunk| {
                let part = chunk.to_vec();
                let f = f.clone();
                move || {
                    let mut frame = forward::Frame::default();
                    part.into_iter()
                        .map(|(o, h)| Ok((o, f.direct(o, h, &mut frame)?)))
                        .collect::<Result<Reads>>()
                }
            })
            .collect();
        for rows in run(jobs)? {
            result.extend(rows)
        }
    }
    result.sort_unstable_by_key(|x| x.0);
    Ok(result)
}

#[test]
fn ordered_read_shards_join_after_error() -> Result<()> {
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let jobs = (0..participants())
        .map(|i| {
            let seen = seen.clone();
            move || {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if i == 0 {
                    Err(bad())
                } else {
                    Ok(i)
                }
            }
        })
        .collect();
    assert!(run(jobs).is_err());
    assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), participants());
    let rows = run((0..participants())
        .map(|i| move || Ok((i, std::thread::current().id())))
        .collect())?;
    if participants() > width() {
        assert_eq!(rows[0].1, std::thread::current().id())
    }
    for (i, (actual, _)) in rows.into_iter().enumerate() {
        assert_eq!(actual, i)
    }
    Ok(())
}

#[cfg(test)]
fn claim<'a, T>(items: &'a [T], cursor: &std::sync::atomic::AtomicUsize) -> Option<&'a [T]> {
    let first = cursor.fetch_add(32, std::sync::atomic::Ordering::Relaxed);
    (first < items.len()).then(|| &items[first..(first + 32).min(items.len())])
}
#[test]
fn claimed_ranges_cover_ragged_batches_once() -> Result<()> {
    for n in [0, 1, 31, 32, 33, 1023, 1024] {
        let data = Arc::new((0..n).collect::<Vec<_>>());
        let cursor = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let jobs = (0..participants())
            .map(|_| {
                let data = data.clone();
                let cursor = cursor.clone();
                move || {
                    let mut rows = Vec::new();
                    while let Some(chunk) = claim(&data, &cursor) {
                        rows.extend_from_slice(chunk)
                    }
                    Ok(rows)
                }
            })
            .collect();
        let mut actual = run(jobs)?.into_iter().flatten().collect::<Vec<_>>();
        actual.sort_unstable();
        assert_eq!(actual, *data);
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn cpu25() -> u64 {
    #[cfg(target_os = "linux")]
    {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: the thread CPU clock writes one initialized stack timespec.
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) },
            0
        );
        ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}
#[cfg(test)]
pub(super) fn clocks25() -> Vec<u64> {
    pool()
        .unwrap()
        .0
        .iter()
        .map(|worker| {
            let (tx, rx) = sync_channel(1);
            worker.send(Box::new(move || tx.send(cpu25()).unwrap())).unwrap();
            rx.recv().unwrap()
        })
        .collect()
}
#[test]
fn worker_clock_roundtrip_is_monotone() {
    let before = clocks25();
    let after = clocks25();
    assert_eq!(before.len(), width());
    for (a, b) in before.into_iter().zip(after) {
        assert!(b >= a);
    }
}
