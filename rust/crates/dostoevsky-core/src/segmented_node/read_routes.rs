//! Opportunistic routing for one hot partition. Lock order is Node, log, routes.
//! Readers never wait on this latch or hold it over filesystem operations.
//! Only retention and close can revoke an already committed prefix.
use super::*;
use dostoevsky_format::segindex::IdxPart;
const CHUNK: usize = 64;
#[derive(Clone, Debug, Default)]
struct Chunk {
    offsets: Vec<u64>,
    positions: Vec<u32>,
}
#[derive(Clone, Debug, Default)]
struct Hot {
    end: u64,
    chunks: Vec<Arc<Chunk>>,
    entries: usize,
}
impl Hot {
    fn extend(&mut self, part: &IdxPart) {
        let (end, offs, pos) = part.routing_columns();
        // Segment IDs and their sparse prefix are immutable within an epoch.
        for i in self.entries..offs.len() {
            if i % CHUNK == 0 {
                self.chunks.push(Arc::new(Chunk {
                    offsets: Vec::with_capacity(CHUNK),
                    positions: Vec::with_capacity(CHUNK),
                }));
            }
            let tail = Arc::make_mut(self.chunks.last_mut().unwrap());
            tail.offsets.push(offs[i]);
            tail.positions.push(pos[i]);
        }
        self.entries = offs.len();
        self.end = end;
    }
    fn find(&self, off: u64) -> Option<i64> {
        if off >= self.end {
            return None;
        }
        let i = self.chunks.partition_point(|a| a.offsets[0] <= off).checked_sub(1)?;
        let a = &self.chunks[i];
        Some(i64::from(a.positions[a.offsets.partition_point(|o| *o <= off) - 1]))
    }
    fn bytes(&self) -> usize {
        self.chunks.len() * CHUNK * 12
    }
}
// A coarser, exact starting position for the ordinary checked frame walk.
// No unverified reads from hint files and no new persistent format.
#[derive(Debug)]
struct Cold {
    id: u64,
    end: u64,
    entries: usize,
    anchors: Box<[(u64, u32, u32)]>,
}
impl Chunk {
    fn anchor(&self) -> (u64, u32, u32) {
        let mut bytes = [0u8; CHUNK * 12];
        for ((dst, off), pos) in bytes.chunks_exact_mut(12).zip(&self.offsets).zip(&self.positions) {
            dst[..8].copy_from_slice(&off.to_le_bytes());
            dst[8..].copy_from_slice(&pos.to_le_bytes());
        }
        (
            self.offsets[0],
            self.positions[0],
            crc32c::checksum(&bytes[..self.offsets.len() * 12]),
        )
    }
}
impl Cold {
    // Probe the single-partition layout. Any difference, including a
    // multi-partition layout, simply leaves the trusted coarse anchor.
    fn refine(&self, dir: &Path, i: usize, off: u64) -> Option<i64> {
        use dostoevsky_format::segindex::{idx_name, SINGLE_PART_SPARSE_START};
        let f = File::open(join(dir, idx_name(self.id))).ok()?;
        let mut buf = [0u8; CHUNK * 12];
        let len = (self.entries - i * CHUNK).min(CHUNK) * 12;
        let data = &mut buf[..len];
        let at = SINGLE_PART_SPARSE_START + (i * CHUNK * 12) as u64;
        if read_full_at(&f, data, at).ok()? != len || crc32c::checksum(data) != self.anchors[i].2 {
            return None;
        }
        data.chunks_exact(12).rev().find_map(|row| {
            let offset = u64::from_le_bytes(row[..8].try_into().ok()?);
            let pos = u32::from_le_bytes(row[8..].try_into().ok()?);
            (offset <= off).then_some(i64::from(pos))
        })
    }
    fn find(&self, dir: &Path, off: u64) -> Option<i64> {
        if off >= self.end {
            return None;
        }
        let i = self.anchors.partition_point(|a| a.0 <= off).checked_sub(1)?;
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-zstd", feature = "sealed-lz4")))]
        crate::seglayer::probe::route(0, 1);
        if off - self.anchors[i].0 >= dostoevsky_format::segindex::SPARSE_STRIDE {
            if let Some(pos) = self.refine(dir, i, off) {
                #[cfg(all(feature = "codec-probe", any(feature = "sealed-zstd", feature = "sealed-lz4")))]
                crate::seglayer::probe::route(1, 1);
                return Some(pos);
            }
        }
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-zstd", feature = "sealed-lz4")))]
        crate::seglayer::probe::anchor(off - self.anchors[i].0 >= dostoevsky_format::segindex::SPARSE_STRIDE);
        Some(i64::from(self.anchors[i].1))
    }
}
#[derive(Default, Debug, Clone)]
struct Directory {
    parts: BTreeMap<u64, ColdEntry>,
    bytes: usize,
}
type ColdEntry = Arc<Cold>;
impl Directory {
    fn demote(&mut self, first: u64, id: u64, hot: &Hot) {
        let anchors: Box<[_]> = hot.chunks.iter().map(|a| a.anchor()).collect();
        self.bytes += anchors.len() * 16;
        if let Some(old) = self.parts.insert(
            first,
            Arc::new(Cold {
                id,
                end: hot.end,
                entries: hot.entries,
                anchors,
            }),
        ) {
            self.bytes -= old.anchors.len() * 16;
        }
        while self.bytes > 4 << 20 || self.parts.len() > 32768 {
            let (_, old) = self.parts.pop_first().unwrap();
            self.bytes -= old.anchors.len() * 16;
        }
    }
}

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, RwLock,
};

#[derive(Default, Debug)]
pub(crate) struct ReadRoutes {
    epoch: AtomicU64,
    slot: RwLock<Option<Arc<Table>>>,
}
#[derive(Debug, Clone)]
struct Table {
    p: Partition,
    dir: std::path::PathBuf,
    pid: u32,
    base: i64,
    next: i64,
    active: Option<(u64, i64)>,
    parts: BTreeMap<u64, (u64, Arc<Hot>)>,
    cold: Arc<Directory>,
    bytes: usize,
}
impl ReadRoutes {
    pub(super) fn generation(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    pub(crate) fn clear(&self) {
        let mut slot = self.slot.write().unwrap_or_else(|e| e.into_inner());
        self.epoch.fetch_add(1, Ordering::Release);
        *slot = None;
    }
    // Called while pinning a writer window or resolving a miss. A sparse
    // part only covers the records present at capture, including on rollover.
    pub(super) fn remember(
        &self,
        log: &SegLog,
        p: &Partition,
        pid: u32,
        base: i64,
        next: i64,
        ids: impl Iterator<Item = u64>,
    ) {
        const LIMIT: usize = 4 << 20;
        let Ok(mut slot) = self.slot.try_write() else { return };
        if slot
            .as_ref()
            .is_none_or(|t| t.p != *p || t.base != base || t.pid != pid)
        {
            *slot = Some(Arc::new(Table {
                active: None,
                p: p.clone(),
                dir: log.dir.clone(),
                pid,
                base,
                next,
                parts: BTreeMap::new(),
                cold: Default::default(),
                bytes: 0,
            }));
        }
        let t = Arc::make_mut(slot.as_mut().unwrap());
        t.active = log.active.as_ref().map(|a| (a.id, a.end));
        t.next = next;
        for id in ids {
            let Some(part) = log.cached_sparse(id, pid) else {
                continue;
            };
            let (_, offs, _) = part.routing_columns();
            if offs.len().div_ceil(CHUNK) * CHUNK * 12 > LIMIT {
                continue;
            }
            let mut hot = t
                .parts
                .remove(&part.first)
                .map(|(_, old)| {
                    t.bytes -= old.bytes();
                    old
                })
                .unwrap_or_default();
            if hot.end != part.routing_columns().0 {
                Arc::make_mut(&mut hot).extend(part);
            }
            while t.bytes + hot.bytes() > LIMIT || t.parts.len() >= 256 {
                let (first, (seg, old)) = t.parts.pop_first().unwrap();
                t.bytes -= old.bytes();
                Arc::make_mut(&mut t.cold).demote(first, seg, &old);
            }
            t.bytes += hot.bytes();
            t.parts.insert(part.first, (id, hot));
        }
    }
    pub(super) fn try_pin<'a>(
        &self,
        node: Option<&Node>,
        ctx: &Context,
        p: &Partition,
        upper: i64,
        items: &[DocumentLocator<'a>],
    ) -> Option<PinnedRead<'a>> {
        let slot = self.slot.try_read().ok()?;
        let t = slot.as_ref()?.clone();
        if *p != t.p || upper < t.base || upper > t.next {
            return None;
        }
        let epoch = self.epoch.load(Ordering::Acquire);
        drop(slot);
        let mut resolved = Vec::with_capacity(items.len());
        let mut missing = Vec::new();
        for &item in items {
            if item.offset < t.base || item.offset >= upper {
                return None;
            }
            let off = item.offset as u64;
            let found = t
                .parts
                .range(..=off)
                .next_back()
                .and_then(|(_, (id, part))| part.find(off).map(|at| (*id, at)))
                .or_else(|| {
                    t.cold
                        .parts
                        .range(..=off)
                        .next_back()
                        .and_then(|(_, part)| part.find(&t.dir, off).map(|at| (part.id, at)))
                });
            if found.is_none() {
                missing.push(item)
            }
            resolved.push(found);
        }
        let pid = t.pid;
        let dir = &t.dir;
        let mut files = BTreeMap::new();
        let mut slow = Vec::new();
        if !missing.is_empty() {
            if missing.len() == items.len() {
                return None;
            }
            let pin = node?.pin_positions(ctx, p, upper, &missing).ok()?;
            if pin.pid != pid {
                return None;
            }
            files = pin.files;
            slow = pin.positions;
        }
        let mut slow = slow.into_iter();
        let mut positions = Vec::with_capacity(items.len());
        for (route, &item) in resolved.into_iter().zip(items) {
            let (id, at) = match route {
                Some(pair) => pair,
                None => {
                    let (id, at, _) = slow.next()?;
                    (id, at)
                }
            };
            positions.push((id, at, item));
            ctx.err().ok()?;
            let full = files.len() >= 128;
            if let std::collections::btree_map::Entry::Vacant(slot) = files.entry(id) {
                if full {
                    return None;
                }
                let file = Sealed::open(&join(dir, seg_name(id)), id).ok()?;
                let end = t.active.filter(|a| a.0 == id).map_or(file.len, |a| a.1.min(file.len));
                slot.insert(PinnedFile { file, end });
            }
        }
        // Before this point a concurrent unlink/reopen forces revalidation.
        // After this point the open descriptors own the read.
        (self.epoch.load(Ordering::Acquire) == epoch).then_some(PinnedRead { pid, files, positions })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::Message;

    #[test]
    fn singleton_publication_shares_frozen_chunks() {
        use dostoevsky_format::segindex::SegIndex;
        let mut source = SegIndex::default();
        let mut hot = Hot::default();
        for offset in 0..32768u64 {
            let before = hot.clone();
            source.observe(
                &Record3 {
                    offset,
                    ..Default::default()
                },
                (offset * 100) as i64,
            );
            hot.extend(source.sparse(0).unwrap());
            if before.entries >= CHUNK {
                assert!(Arc::ptr_eq(&before.chunks[0], &hot.chunks[0]));
            }
            assert_eq!(hot.find(offset), Some((offset / 16 * 1600) as i64));
            assert_eq!(before.find(offset), None);
        }
        assert_eq!(hot.chunks.len(), 32);
    }

    #[test]
    fn corrupt_sparse_slice_uses_the_trusted_anchor() {
        use dostoevsky_format::segindex::{idx_name, SINGLE_PART_SPARSE_START};
        let dir = std::env::temp_dir().join(format!(
            "hint-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(idx_name(1));
        let chunk = Chunk {
            offsets: vec![0, 16],
            positions: vec![100, 200],
        };
        let cold = Cold {
            id: 1,
            end: 32,
            entries: 2,
            anchors: Box::new([chunk.anchor()]),
        };
        let mut bytes = vec![0; SINGLE_PART_SPARSE_START as usize];
        for (off, pos) in chunk.offsets.iter().zip(&chunk.positions) {
            bytes.extend(off.to_le_bytes());
            bytes.extend(pos.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-zstd", feature = "sealed-lz4")))]
        crate::seglayer::probe::anchors();
        assert_eq!(cold.find(&dir, 15), Some(100));
        assert_eq!(cold.find(&dir, 31), Some(200));
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(cold.find(&dir, 31), Some(100));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(cold.find(&dir, 31), Some(100));
        #[cfg(all(feature = "codec-probe", any(feature = "sealed-zstd", feature = "sealed-lz4")))]
        assert_eq!(crate::seglayer::probe::anchors(), [1, 2]);
    }

    #[test]
    fn mixed_routes_survive_eviction_and_partial_misses() {
        exercise(270, 8, 2)
    }
    #[test]
    #[ignore = "release scale probe with 2417 forced journal segments"]
    fn scattered_route_pressure() {
        exercise(2417, 512, 220)
    }
    fn exercise(segments: usize, batch: usize, samples: usize) {
        let _turn = crate::seam::test_turn();
        let dir = std::env::temp_dir().join(format!(
            "routes-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = config_from_json(br#"{"Node":"a","Nodes":["a"],"Topics":{"jobs":1}}"#).unwrap();
        let n = Node::open_segmented(&dir, &cfg).unwrap();
        #[cfg(feature = "sealed-lz4")]
        n.enable_sealed_lz4().unwrap();
        n.use_route_filters();
        n.write_lock().roll_bytes = 1;
        let p = Partition::new("jobs", 0);
        let ctx = Context::background();
        let mut gap = 0;
        for i in 0..segments {
            let rows: Vec<_> = (i * batch..(i + 1) * batch)
                .map(|j| Publication {
                    topic: "jobs".into(),
                    message: Message {
                        id: format!("id-{j}"),
                        value: Some(vec![j as u8; 64]),
                        ..Default::default()
                    },
                })
                .collect();
            assert_eq!(n.publish_batch(&ctx, &rows).unwrap()[0].offset, (i * batch) as i64);
            if i == 1 {
                gap = batch;
                continue;
            }
            n.pin_window(&ctx, &p, (i * batch) as i64, ((i + 1) * batch) as i64)
                .unwrap();
        }
        let upper = (segments * batch) as i64;
        let mut times = vec![];
        {
            let lock = n.write_lock();
            assert_eq!(lock.seg().unwrap().ids.len(), segments - 1);
            let routes = n.routes().slot.read().unwrap().as_ref().unwrap().clone();
            assert_eq!(routes.parts.len(), 256);
            assert_eq!(routes.cold.parts.len(), segments - 257);
            // Distinct segments, reverse caller order and a late mismatch.
            // The held write guard rules out a fallback on this covered set.
            let ids: Vec<_> = (2..202).rev().map(|i| format!("id-{}", i * batch)).collect();
            let mut locs: Vec<_> = ids
                .iter()
                .zip((2..202).rev())
                .map(|(id, i)| DocumentLocator {
                    offset: (i * batch) as i64,
                    expected_id: id,
                })
                .collect();
            let got = n.read_at_checked(&ctx, &p, upper, &locs).unwrap();
            assert_eq!(got.len(), 200);
            assert!(got.iter().zip(&locs).all(|(a, b)| a.offset == b.offset));
            locs[199].expected_id = "wrong";
            assert!(n
                .read_at_checked(&ctx, &p, upper, &locs)
                .unwrap_err()
                .is(Kind::Conflict));
            let mut state = 13u64;
            for r in 0..samples {
                let offsets: Vec<_> = (0..100)
                    .map(|i| {
                        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                        let j = (state >> 16) as usize % (segments * batch);
                        if i == 0 {
                            batch - 1
                        } else if i == 1 || j / batch == 1 {
                            segments * batch - 1
                        } else {
                            j
                        }
                    })
                    .collect();
                let ids: Vec<_> = offsets.iter().map(|j| format!("id-{j}")).collect();
                let locs: Vec<_> = offsets
                    .iter()
                    .zip(&ids)
                    .map(|(&j, id)| DocumentLocator {
                        offset: j as i64,
                        expected_id: id,
                    })
                    .collect();
                let t = std::time::Instant::now();
                let pin = n.routes().try_pin(None, &ctx, &p, upper, &locs).unwrap();
                let got = pin.read(&ctx, &p).unwrap();
                if r >= 20 {
                    times.push(t.elapsed().as_nanos());
                }
                for (record, j) in got.iter().zip(&offsets) {
                    assert_eq!(record.offset, *j as i64);
                    assert_eq!(record.value.get().unwrap(), &vec![*j as u8; 64]);
                }
            }
            times.sort_unstable();
            if !times.is_empty() {
                println!("segments={segments} batch={batch} hot={} cold={} hot_bytes={} anchor_bytes={} samples={} body100_p95_ns={}",routes.parts.len(),routes.cold.parts.len(),routes.bytes,routes.cold.bytes,times.len(),times[(times.len()*95).div_ceil(100)-1]);
            }
        }
        let id = format!("id-{gap}");
        let items = [
            DocumentLocator {
                offset: 0,
                expected_id: "id-0",
            },
            DocumentLocator {
                offset: gap as i64,
                expected_id: &id,
            },
            DocumentLocator {
                offset: 0,
                expected_id: "id-0",
            },
        ];
        assert!(n.routes().try_pin(None, &ctx, &p, upper, &items).is_none());
        let mixed = n.routes().try_pin(Some(&n), &ctx, &p, upper, &items).unwrap();
        assert_eq!(
            mixed
                .read(&ctx, &p)
                .unwrap()
                .iter()
                .map(|r| r.offset)
                .collect::<Vec<_>>(),
            [0, gap as i64, 0]
        );
        n.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
