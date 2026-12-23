// A delta retains its minimum input live count, including after a partial
// merge. A reset (purge) is an ordered barrier, never a commutative add.
use super::*;
#[derive(Default, Clone, Copy)]
struct Change {
    add: u64,
    remove: u64,
    need: u64,
}
impl Change {
    fn encode(self) -> Vec<u8> {
        let mut v = vec![1];
        for n in [self.add, self.remove, self.need] {
            write_u64(&mut v, n)
        }
        v
    }
    fn read(v: &[u8]) -> Result<Self> {
        if v.len() != 25 || v[0] != 1 {
            return Err(bad());
        }
        let c = Self {
            add: number(&v[1..9])?,
            remove: number(&v[9..17])?,
            need: number(&v[17..])?,
        };
        if c.need > c.remove || c.need < c.remove.saturating_sub(c.add) {
            return Err(bad());
        }
        Ok(c)
    }
    fn then(self, b: Self) -> Result<Self> {
        let need = (self.remove as u128 + b.need as u128).saturating_sub(self.add as u128);
        Ok(Self {
            add: self.add.checked_add(b.add).ok_or_else(limit)?,
            remove: self.remove.checked_add(b.remove).ok_or_else(limit)?,
            need: self.need.max(need.try_into().map_err(|_| limit())?),
        })
    }
    fn apply(self, n: Counts) -> Result<Counts> {
        if n.live < self.need {
            return Err(bad());
        }
        Ok(Counts {
            physical: n.physical.checked_add(self.add).ok_or_else(limit)?,
            live: n
                .live
                .checked_add(self.add)
                .ok_or_else(limit)?
                .checked_sub(self.remove)
                .ok_or_else(bad)?,
        })
    }
}
pub(super) fn delta(remove: u64, add: u64) -> Vec<u8> {
    Change {
        add,
        remove,
        need: remove,
    }
    .encode()
}
pub(super) fn combine(old: &[u8], new: &[u8]) -> Result<Vec<u8>> {
    if new.len() == 16 {
        return Ok(LiveCut::decode_counts(new)?.encode());
    }
    let rhs = Change::read(new)?;
    if old.len() == 16 {
        return Ok(rhs.apply(LiveCut::decode_counts(old)?)?.encode());
    }
    Ok(Change::read(old)?.then(rhs)?.encode())
}
impl LiveCut {
    pub(super) fn resolve_count(&self, key: &[u8]) -> Result<Counts> {
        let mut tail = Change::default();
        for v in packed::values(&self.mem, key) {
            if v.len() == 16 {
                return tail.apply(Self::decode_counts(&v)?);
            }
            tail = Change::read(&v)?.then(tail)?;
        }
        for (i, r) in self.runs.iter().enumerate().rev() {
            if let Some(v) = r.lookup(key, self, i)? {
                if v.len() == 16 {
                    return tail.apply(Self::decode_counts(&v)?);
                }
                tail = Change::read(&v)?.then(tail)?;
            }
        }
        if self.blind {
            return tail.apply(Counts::default());
        }
        Err(bad())
    }
}
pub(super) fn absolute(v: &[u8]) -> Result<Counts> {
    if v.len() == 16 {
        LiveCut::decode_counts(v)
    } else {
        Change::read(v)?.apply(Counts::default())
    }
}
#[test]
fn counter_partial_merge_preserves_prefix_requirements() {
    let a = delta(3, 5);
    let b = delta(2, 0);
    let d = combine(&a, &b).unwrap();
    assert_eq!(d.len(), 25);
    let abs = Counts { physical: 4, live: 3 }.encode();
    assert_eq!(
        combine(&abs, &d).unwrap(),
        combine(&combine(&abs, &a).unwrap(), &b).unwrap()
    );
    assert!(combine(&Counts { physical: 4, live: 2 }.encode(), &d).is_err());
    assert_eq!(combine(&d, &abs).unwrap(), abs);
    assert!(combine(
        &Counts {
            physical: u64::MAX,
            live: 1
        }
        .encode(),
        &delta(0, 1)
    )
    .is_err());
}

// A term's dead count is its last absolute debt plus subsequent removals.
// Addition does not change debt. Including older resets only overestimates.
#[derive(Default)]
pub(super) struct Certificate {
    pub(super) omitted: u64,
    pub(super) terms: std::collections::BinaryHeap<std::cmp::Reverse<(u64, Vec<u8>)>>,
}
impl Certificate {
    pub(super) fn observe(&mut self, id: &[u8], value: &[u8]) -> Result<()> {
        const KEEP: usize = 128;
        let n = if value.len() == 16 {
            let c = LiveCut::decode_counts(value)?;
            c.physical.checked_sub(c.live).ok_or_else(bad)?
        } else {
            Change::read(value)?.remove
        };
        if n <= 1 || (self.terms.len() == KEEP && self.terms.peek().is_some_and(|std::cmp::Reverse((x, _))| *x >= n)) {
            self.omitted = self.omitted.max(n);
        } else {
            self.terms.push(std::cmp::Reverse((n, id.to_vec())));
            if self.terms.len() > KEEP {
                let std::cmp::Reverse((v, _)) = self.terms.pop().unwrap();
                self.omitted = self.omitted.max(v)
            }
        }
        Ok(())
    }
}
#[test]
fn omitted_debt_is_conservative_after_eviction() -> Result<()> {
    let mut c = Certificate::default();
    for n in 1u64..=200 {
        c.observe(&n.to_be_bytes(), &delta(n, 0))?;
    }
    assert_eq!(c.omitted, 72);
    assert_eq!(c.terms.len(), 128);
    assert!(!Counts { physical: 33, live: 1 }.exceeds_slack());
    assert!(Counts { physical: 34, live: 1 }.exceeds_slack());
    assert!(Counts { physical: 33, live: 0 }.exceeds_slack());
    Ok(())
}
