use super::record_from;
use crate::errors::Result;
use crate::journal::join;
use crate::node::{conflict, expired, from_io, from_seg, invalid, Context, Inner, Node, Partition, Record};
use crate::seglayer::{read_record_in, seg_name};
use std::collections::{btree_map::Entry, BTreeMap};
use std::fs::File;

const GROUP_SIZE: usize = 128;

#[cfg(test)]
thread_local! {
    static AFTER_PIN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
}

/// A record's logical position and the producer ID expected at that position.
#[derive(Clone, Copy, Debug)]
pub struct DocumentLocator<'a> {
    pub offset: i64,
    pub expected_id: &'a str,
}

struct PinnedFile {
    file: File,
    end: i64,
}

impl Node {
    /// Reads records from a segmented partition below the exclusive upper offset.
    /// Returns records in locator order, including duplicates, or returns an error for the entire batch.
    /// At most 128 segment descriptors are held at once.
    pub fn read_at_checked(
        &self,
        ctx: &Context,
        partition: &Partition,
        upper: i64,
        items: &[DocumentLocator<'_>],
    ) -> Result<Vec<Record>> {
        self.read_at_checked_groups(ctx, partition, upper, items, || {})
    }

    fn read_at_checked_groups(
        &self,
        ctx: &Context,
        partition: &Partition,
        upper: i64,
        items: &[DocumentLocator<'_>],
        mut between_groups: impl FnMut(),
    ) -> Result<Vec<Record>> {
        let (first, rest) = items.split_at(items.len().min(GROUP_SIZE));
        let mut rows = self.read_checked_group(ctx, partition, upper, first)?;
        if !rest.is_empty() {
            for group in rest.chunks(GROUP_SIZE) {
                between_groups();
                rows.extend(self.read_checked_group(ctx, partition, upper, group)?);
            }

            // Earlier groups have released their descriptors. Recheck their common visibility before returning.
            let node = self.read_lock();
            node.check_stream(partition)?;
            let (base, _) = node.stream_bounds(partition);
            if items.iter().any(|item| item.offset < base) {
                return Err(expired());
            }
        }
        ctx.err()?;
        Ok(rows)
    }

    fn read_checked_group(
        &self,
        ctx: &Context,
        partition: &Partition,
        upper: i64,
        items: &[DocumentLocator<'_>],
    ) -> Result<Vec<Record>> {
        ctx.err()?;
        let mut files = BTreeMap::new();
        let mut positions = Vec::with_capacity(items.len());
        let pid = {
            let node = self.read_lock();
            node.check_stream(partition)?;
            let mut log = node.seg().ok_or_else(invalid)?;
            let (base, next) = Inner::bounds_in(&log, partition);
            if upper < 0 || upper > next {
                return Err(invalid());
            }
            if upper < base {
                return Err(expired());
            }
            let pid = log.state.pid(&partition.key()).unwrap_or(0);
            for item in items {
                ctx.err()?;
                if item.offset < 0
                    || item.offset >= upper
                    || item.expected_id.is_empty()
                    || item.expected_id.len() > 256
                {
                    return Err(invalid());
                }
                if item.offset < base {
                    return Err(expired());
                }
                let (id, pos) = log.locate(pid, item.offset as u64).map_err(from_seg)?;
                if let Entry::Vacant(slot) = files.entry(id) {
                    // The descriptor outlives an unlink. Capture the active end while appends are excluded.
                    let pinned = if let Some(active) = log.active.as_ref().filter(|active| active.id == id) {
                        PinnedFile {
                            file: active.file().try_clone().map_err(from_io)?,
                            end: active.end,
                        }
                    } else {
                        let file = File::open(join(&log.dir, seg_name(id))).map_err(from_io)?;
                        let end = file.metadata().map_err(from_io)?.len() as i64;
                        PinnedFile { file, end }
                    };
                    slot.insert(pinned);
                }
                positions.push((id, pos));
            }
            pid
        };

        #[cfg(test)]
        AFTER_PIN.with(|hook| {
            if let Some(action) = hook.borrow_mut().take() {
                action();
            }
        });

        let mut records = Vec::with_capacity(items.len());
        for (item, (id, pos)) in items.iter().zip(positions) {
            ctx.err()?;
            let pinned = &files[&id];
            let record =
                read_record_in(&pinned.file, pinned.end, id, pos, pid, item.offset as u64).map_err(from_seg)?;
            if record.id != item.expected_id.as_bytes() {
                return Err(conflict());
            }
            records.push(record_from(partition, record));
        }
        Ok(records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::Kind;
    use crate::node::{Config, Message};
    use dostoevsky_format::gobind::Slice;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!("dostoevsky-checked-{}-{time}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn pinned_descriptor_survives_retirement_before_read() {
        let scratch = Scratch::new();
        let mut nodes = Slice::default();
        nodes.set(vec!["a".to_owned()]);
        let config = Config {
            node: "a".into(),
            nodes,
            topics: Some(vec![("events".into(), 1)]),
        };
        let node = Node::open_segmented(&scratch.0, &config).unwrap();
        let ctx = Context::background();
        let partition = Partition::new("events", 0);
        for id in ["warmup", "older"] {
            node.publish(
                &ctx,
                "events",
                Message {
                    id: id.into(),
                    value: Some(id.as_bytes().to_vec()),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        node.commit_batch(&ctx, &partition, "consumer", 0, 1, None).unwrap();
        node.retain(&ctx, &BTreeMap::from([(partition.clone(), 1)])).unwrap();
        node.commit_batch(&ctx, &partition, "consumer", 1, 2, None).unwrap();
        let retired = scratch.0.join("segments").join(seg_name(1));
        assert!(retired.exists());
        let writer = node.clone();
        let part = partition.clone();
        AFTER_PIN.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                writer
                    .retain(&Context::background(), &BTreeMap::from([(part, 2)]))
                    .unwrap();
                assert!(!retired.exists());
            }))
        });
        let result = node
            .read_at_checked(
                &ctx,
                &partition,
                2,
                &[DocumentLocator {
                    offset: 1,
                    expected_id: "older",
                }],
            )
            .unwrap();
        assert_eq!(result[0].id, "older");
        assert_eq!(result[0].offset, 1);
        node.close().unwrap();
    }

    #[test]
    fn checked_reads_preserve_order_and_reject_a_retired_earlier_group() {
        let scratch = Scratch::new();
        let mut nodes = Slice::default();
        nodes.set(vec!["a".to_owned()]);
        let config = Config {
            node: "a".into(),
            nodes,
            topics: Some(vec![("events".into(), 1)]),
        };
        let node = Node::open_segmented(&scratch.0, &config).unwrap();
        let ctx = Context::background();
        let partition = Partition::new("events", 0);
        let publish = |id: &str| {
            node.publish(
                &ctx,
                "events",
                Message {
                    id: id.into(),
                    value: Some(id.as_bytes().to_vec()),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        publish("warmup");
        let older = publish("older");
        node.commit_batch(&ctx, &partition, "consumer", 0, 1, None).unwrap();
        node.retain(&ctx, &BTreeMap::from([(partition.clone(), 1)])).unwrap();
        let newer = publish("newer");
        node.commit_batch(&ctx, &partition, "consumer", 1, 2, None).unwrap();

        let old = DocumentLocator {
            offset: older.offset,
            expected_id: &older.id,
        };
        let new = DocumentLocator {
            offset: newer.offset,
            expected_id: &newer.id,
        };
        let mut items = vec![old; GROUP_SIZE];
        let at_boundary = node.read_at_checked(&ctx, &partition, 3, &items).unwrap();
        assert_eq!(at_boundary, vec![older.clone(); GROUP_SIZE]);

        items.push(new);
        items[1] = new;
        let one_over_boundary = node.read_at_checked(&ctx, &partition, 3, &items).unwrap();
        let mut expected = vec![older.clone(); GROUP_SIZE];
        expected[1] = newer.clone();
        expected.push(newer.clone());
        assert_eq!(one_over_boundary, expected);

        assert!(node
            .read_at_checked(&ctx, &partition, 2, &[new])
            .unwrap_err()
            .is(Kind::Invalid));
        items[GROUP_SIZE].expected_id = "wrong";
        assert!(node
            .read_at_checked(&ctx, &partition, 3, &items)
            .unwrap_err()
            .is(Kind::Conflict));
        items[GROUP_SIZE] = new;

        let (cancelled, cancel) = Context::with_cancel();
        let error = node
            .read_at_checked_groups(&cancelled, &partition, 3, &items, || cancel.cancel())
            .unwrap_err();
        assert_eq!(error, cancelled.err().unwrap_err());

        let retired = scratch.0.join("segments").join(seg_name(1));
        assert!(retired.is_file());
        let error = node
            .read_at_checked_groups(&ctx, &partition, 3, &items, || {
                node.retain(&ctx, &BTreeMap::from([(partition.clone(), 2)])).unwrap();
                assert!(!retired.exists());
            })
            .unwrap_err();
        assert!(error.is(Kind::Expired));

        node.close().unwrap();
        let reopened = Node::open_segmented(&scratch.0, &config).unwrap();
        assert_eq!(
            reopened.read_at_checked(&ctx, &partition, 3, &[new]).unwrap(),
            vec![newer]
        );
        assert!(reopened
            .read_at_checked(&ctx, &partition, 3, &[old])
            .unwrap_err()
            .is(Kind::Expired));
        reopened.close().unwrap();
    }
}
