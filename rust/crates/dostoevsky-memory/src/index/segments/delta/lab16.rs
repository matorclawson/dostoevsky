//! Bounded parallel work on a private group. Never publish worker-local state.
use super::*;
use rayon::prelude::*;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::OnceLock;

pub(super) fn width() -> usize {
    match MODE4212.get() {
        17 => 2,
        18 => 4,
        _ => 1,
    }
}
pub(super) fn map<A: Send, B: Send>(
    p: usize,
    parts: Vec<A>,
    op: impl Fn(A) -> Result<B> + Sync + Send,
) -> Result<Vec<B>> {
    static TWO: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    static FOUR: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let slot = match p {
        2 => &TWO,
        4 => &FOUR,
        _ => return Err(bad()),
    };
    let pool = slot
        .get_or_init(|| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(p)
                .thread_name(|i| format!("fold16-{i}"))
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(bad)?;
    pool.install(|| parts.into_par_iter().map(op).collect())
}
type Death = (u64, Option<(DocRow, usize)>);
pub(super) fn removed(
    cut: &LiveCut,
    offsets: &BTreeSet<u64>,
    start: u64,
    direct: &HashMap<u64, forward::Hint>,
    dense: bool,
    p: usize,
) -> Result<(Vec<Death>, Vec<exact::Changes>)> {
    let mut parts = vec![Vec::new(); p];
    for &o in offsets.range(..start) {
        parts[o as usize % p].push(o);
    }
    let results = map(p, parts, |ids| {
        let mut m = store::Membership::new(cut);
        let mut changes = exact::Changes::default();
        let mut rows = Vec::with_capacity(ids.len());
        for o in ids {
            let hint = if dense && offsets.len() > 1 {
                None
            } else {
                direct.get(&o).copied()
            };
            let value = match m.hinted(o, hint)? {
                None => None,
                Some(v) => Some((exact::remove_impl(&v, &mut changes, true)?, v.len())),
            };
            rows.push((o, value));
        }
        Ok((rows, changes))
    })?;
    let mut rows = vec![];
    let mut changes = vec![];
    for (mut r, c) in results {
        rows.append(&mut r);
        changes.push(c)
    }
    rows.sort_unstable_by_key(|x| x.0);
    Ok((rows, changes))
}
pub(super) fn shard(key: &[u8], p: usize) -> usize {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish() as usize % p
}
