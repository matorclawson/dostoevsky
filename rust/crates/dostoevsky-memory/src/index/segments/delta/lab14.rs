//! Alternate handoff and winner representation for the disposable benchmark.
use super::*;
#[derive(Default)]
pub(super) struct Flat {
    data: Vec<u8>,
    ends: Vec<([u32; 3], i64)>,
}
impl Flat {
    pub fn pack(&mut self, rows: &[Record]) -> Result<()> {
        self.clear();
        for r in rows {
            let mut end = [0; 3];
            for (j, b) in [r.key.as_bytes(), r.id.as_bytes(), r.value.get().ok_or_else(bad)?]
                .into_iter()
                .enumerate()
            {
                let n = self.data.len().checked_add(b.len()).ok_or_else(limit)?;
                if n > 8 << 20 {
                    return Err(limit());
                }
                self.data.extend_from_slice(b);
                end[j] = n as u32;
            }
            self.ends.push((end, r.offset));
        }
        Ok(())
    }
    pub fn clear(&mut self) {
        self.data.clear();
        self.ends.clear();
    }
    pub fn unpack(&self, rows: &mut Vec<Record>) -> Result<()> {
        rows.resize_with(self.ends.len(), || Record {
            topic: TOPIC.into(),
            ..Default::default()
        });
        let mut start = 0;
        for (r, &([a, b, c], off)) in rows.iter_mut().zip(&self.ends) {
            let data = |i: u32, j: u32| self.data.get(i as usize..j as usize).ok_or_else(bad);
            r.key.clear();
            r.key.push_str(std::str::from_utf8(data(start, a)?).map_err(|_| bad())?);
            r.id.clear();
            r.id.push_str(std::str::from_utf8(data(a, b)?).map_err(|_| bad())?);
            r.value.replace_bytes(data(b, c)?);
            r.offset = off;
            start = c;
        }
        if start as usize != self.data.len() {
            return Err(bad());
        }
        Ok(())
    }
}
#[test]
fn flat_roundtrip_and_bad_end() -> Result<()> {
    let mut f = Flat::default();
    let mut rows = vec![];
    let mut r = Record {
        topic: TOPIC.into(),
        key: "ñ".into(),
        id: "producer".into(),
        offset: 82,
        ..Default::default()
    };
    r.value.set(vec![4, 0, 3]);
    f.pack(&[r.clone()])?;
    f.unpack(&mut rows)?;
    assert_eq!(rows[0], r);
    r.value.set(vec![5]);
    f.pack(&[r.clone()])?;
    f.unpack(&mut rows)?;
    assert_eq!(rows[0], r);
    f.ends[0].0[1] = u32::MAX;
    assert!(f.unpack(&mut rows).is_err());
    Ok(())
}

// Preserve exact ascending order and avoid quadratic insertion for large ties.
pub(super) enum Winners {
    Inline(Option<u64>),
    Many(BTreeSet<u64>),
}
impl Default for Winners {
    fn default() -> Self {
        if MODE4212.get() >= 8 {
            Self::Inline(None)
        } else {
            Self::Many(BTreeSet::new())
        }
    }
}
impl Winners {
    pub fn insert(&mut self, id: u64) -> bool {
        match self {
            Self::Many(s) => s.insert(id),
            Self::Inline(slot) => match *slot {
                None => {
                    *slot = Some(id);
                    true
                }
                Some(old) if old == id => false,
                Some(old) => {
                    *self = Self::Many(BTreeSet::from([old, id]));
                    true
                }
            },
        }
    }
    pub fn remove(&mut self, id: &u64) -> bool {
        match self {
            Self::Many(s) => s.remove(id),
            Self::Inline(o) => o.take_if(|v| v == id).is_some(),
        }
    }
    pub fn retain(&mut self, mut keep: impl FnMut(&u64) -> bool) {
        match self {
            Self::Many(s) => s.retain(keep),
            Self::Inline(o) => {
                o.take_if(|v| !keep(v));
            }
        }
    }
    pub fn len(&self) -> usize {
        match self {
            Self::Many(s) => s.len(),
            Self::Inline(o) => usize::from(o.is_some()),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
impl IntoIterator for Winners {
    type Item = u64;
    type IntoIter = std::iter::Chain<std::option::IntoIter<u64>, std::collections::btree_set::IntoIter<u64>>;
    fn into_iter(self) -> Self::IntoIter {
        let (a, b) = match self {
            Self::Inline(o) => (o, BTreeSet::new()),
            Self::Many(s) => (None, s),
        };
        a.into_iter().chain(b)
    }
}
#[test]
fn inline_ties_are_exact() {
    let mut ids = Winners::Inline(None);
    assert!(ids.insert(9));
    assert!(!ids.insert(9));
    assert!(ids.insert(2));
    assert!(ids.insert(5));
    assert!(!ids.remove(&3));
    assert!(ids.remove(&5));
    assert_eq!(ids.into_iter().collect::<Vec<_>>(), [2, 9]);
}
