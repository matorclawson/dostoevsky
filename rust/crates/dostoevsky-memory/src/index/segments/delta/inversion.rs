//! Group-local term IDs. Each occurrence points at its predecessor.
//! Reverse-fill posting bytes once per distinct term to restore input order.
use super::*;
#[derive(Default)]
pub(super) struct Arena {
    terms: HashMap<Vec<u8>, u32>,
    lists: Vec<(u32, usize)>,
    links: Vec<(u64, u32)>,
}
impl Arena {
    pub(super) fn push(&mut self, t: &[u8], off: u64) -> Result<()> {
        let i = if let Some(&i) = self.terms.get(t) {
            i
        } else {
            let i = u32::try_from(self.lists.len()).map_err(|_| limit())?;
            self.terms.insert(t.to_vec(), i);
            self.lists.push((u32::MAX, 0));
            i
        };
        let (head, n) = &mut self.lists[i as usize];
        let j = u32::try_from(self.links.len()).map_err(|_| limit())?;
        if j == u32::MAX {
            return Err(limit());
        }
        self.links.push((off, *head));
        *head = j;
        *n += 1;
        Ok(())
    }
    pub(super) fn finish(self, out: &mut Writes, changes: &mut exact::Changes, serial: u64) -> Result<()> {
        let mut offsets = Vec::new();
        for (term, i) in self.terms {
            let (mut head, n) = self.lists[i as usize];
            offsets.clear();
            for _ in 0..n {
                let (off, next) = self.links[head as usize];
                offsets.push(off);
                head = next;
            }
            offsets.reverse();
            let k = exact::id(&term)?;
            let mut prefix = mask(b'q', &k);
            prefix.extend(serial.to_be_bytes());
            let added = &mut changes.entry(k).or_default().1;
            if *added != 0 {
                return Err(bad());
            }
            *added = n as u64;
            for (block, chunk) in offsets.chunks(postings::PER_BLOCK as usize).enumerate() {
                let mut key = prefix.clone();
                key.extend((block as u64).to_be_bytes());
                let mut value = Vec::with_capacity(chunk.len() * 8);
                for &off in chunk {
                    write_u64(&mut value, off)
                }
                out.insert(key, value);
            }
        }
        Ok(())
    }
}
#[cfg(all(test, not(feature = "live-flat")))]
#[test]
fn arena_matches_group_tree() {
    let mut a = Arena::default();
    let mut expected = Writes::default();
    let mut counts = exact::Changes::default();
    for off in 0..postings::PER_BLOCK + 5 {
        for term in [b"x".as_slice(), if off % 2 == 0 { b"abc" } else { b"ab" }] {
            a.push(term, off).unwrap();
            let k = exact::id(term).unwrap();
            let mut key = mask(b'q', &k);
            let n = &mut counts.entry(k).or_default().1;
            key.extend(7u64.to_be_bytes());
            key.extend((*n / postings::PER_BLOCK).to_be_bytes());
            post(&mut expected, key, off);
            *n += 1;
        }
    }
    let mut actual = Writes::default();
    let mut c = exact::Changes::default();
    a.finish(&mut actual, &mut c, 7).unwrap();
    assert_eq!(expected, actual);
    assert_eq!(counts, c);
}
