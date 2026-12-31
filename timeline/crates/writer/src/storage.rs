use super::*;
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM_SIV};
use std::hash::BuildHasher;
use std::io::{Read, Seek};
// Anonymous spill with an independent process-local key. Each offset is used once.
pub(super) struct Spill {
    file: io::BufWriter<fs::File>,
    key: LessSafeKey,
    pos: u64,
    sealed: bool,
}
impl Spill {
    pub fn new(dir: &Path) -> Result<Self> {
        let name = dir.join(format!(".dost-{}", hex(&random::<16>()?)));
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .mode(0o600)
            .create_new(true)
            .open(&name)?;
        fs::remove_file(name)?;
        let key = LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM_SIV, &random::<32>()?).map_err(|_| err("scratch key"))?,
        );
        Ok(Self {
            file: io::BufWriter::with_capacity(65536, f),
            key,
            pos: 0,
            sealed: false,
        })
    }
    fn nonce(pos: u64) -> Nonce {
        let mut b = [0; 12];
        b[..8].copy_from_slice(&pos.to_le_bytes());
        Nonce::assume_unique_for_key(b)
    }
    pub fn append(&mut self, mut b: Vec<u8>) -> Result<(u64, u32)> {
        req(!self.sealed)?;
        let pos = self.pos;
        self.key
            .seal_in_place_append_tag(Self::nonce(pos), Aad::empty(), &mut b)
            .map_err(|_| err("scratch seal"))?;
        let n = u32::try_from(b.len()).map_err(|_| err("scratch row"))?;
        self.pos = pos.checked_add(n as u64).ok_or(err("scratch overflow"))?;
        self.file.write_all(&b)?;
        Ok((pos, n))
    }
    pub fn rewind(&mut self) -> Result<()> {
        self.sealed = true;
        self.file.flush()?;
        self.file.get_mut().rewind()?;
        self.pos = 0;
        Ok(())
    }
    pub fn read(&mut self, (pos, len): (u64, u32)) -> Result<Vec<u8>> {
        req(self.sealed && len >= 16)?;
        let f = self.file.get_mut();
        if self.pos != pos {
            f.seek(io::SeekFrom::Start(pos))?;
        }
        let mut b = vec![0; len as usize];
        f.read_exact(&mut b)?;
        self.pos = pos + len as u64;
        self.key
            .open_in_place(Self::nonce(pos), Aad::empty(), &mut b)
            .map_err(|_| err("scratch authentication"))?;
        b.truncate(b.len() - 16);
        Ok(b)
    }
}
// 8 bytes per common row. A zero low byte indexes the full-width escape vector.
#[derive(Default)]
pub(super) struct Arena {
    names: String,
    offsets: Vec<u32>,
    heads: Vec<u32>,
    hash: std::collections::hash_map::RandomState,
    prev: Vec<u32>,
    rows: Vec<u64>,
    wide: Vec<[u32; 5]>,
    starts: Vec<usize>,
}
impl Arena {
    // Once the postings have been encoded, reuse each first row for its short locator.
    pub fn remember(&mut self, i: u32, p: u32, o: usize, n: usize, w: usize) {
        self.rows[self.starts[i as usize]] =
            (p as u64) << 32 | (o as u64) << 16 | (n as u64) << 8 | w as u64;
    }
    pub fn locator(&self, i: u32) -> Option<[u32; 5]> {
        let x = self.rows[self.starts[i as usize]];
        (x != 0).then_some([
            i,
            (x >> 32) as u32,
            (x >> 16) as u32 & 65535,
            (x >> 8) as u32 & 255,
            x as u32 & 255,
        ])
    }
    pub fn name(&self, i: u32) -> &str {
        let i = i as usize;
        &self.names[self.offsets[i] as usize
            ..self
                .offsets
                .get(i + 1)
                .map_or(self.names.len(), |&x| x as usize)]
    }
    fn intern(&mut self, t: &str, h: u64) -> Result<u32> {
        if self.prev.len() >= 2 * self.heads.len() {
            let n = (self.heads.len() * 2).max(1024);
            let mut slots = vec![u32::MAX; n];
            for i in 0..self.prev.len() {
                let b = self.hash.hash_one(self.name(i as u32)) as usize & (n - 1);
                self.prev[i] = slots[b];
                slots[b] = i as u32;
            }
            self.heads = slots;
        }
        let bucket = h as usize & (self.heads.len() - 1);
        let head = self.heads[bucket];
        let mut i = head;
        while i != u32::MAX {
            if self.name(i) == t {
                return Ok(i);
            }
            i = self.prev[i as usize]
        }
        req(self.names.len() + t.len() <= u32::MAX as usize
            && self.offsets.len() < u32::MAX as usize)?;
        i = self.offsets.len() as u32;
        self.offsets.push(self.names.len() as u32);
        self.names.push_str(t);
        self.heads[bucket] = i;
        self.prev.push(head);
        Ok(i)
    }
    pub fn push(&mut self, t: &str, [p, j, f, d]: [u32; 4]) -> Result<()> {
        let id = self.intern(t, self.hash.hash_one(t))?;
        req(f > 0 && d >= f)?;
        let row = if id < 1 << 24 && p <= 65535 && j <= 255 && f <= 255 && d <= 255 {
            (id as u64) << 40 | (p as u64) << 24 | (j as u64) << 16 | (d as u64) << 8 | f as u64
        } else {
            let w = u32::try_from(self.wide.len()).map_err(|_| err("wide overflow"))?;
            self.wide.push([id, p, j, f, d]);
            (w as u64) << 8
        };
        self.rows.push(row);
        Ok(())
    }
    pub fn expand(&self, &r: &u64) -> [u32; 4] {
        if r & 255 == 0 {
            let [_, p, j, f, d] = self.wide[(r >> 8) as usize];
            [p, j, f, d]
        } else {
            [
                (r >> 24) as u32 & 65535,
                (r >> 16) as u32 & 255,
                r as u32 & 255,
                (r >> 8) as u32 & 255,
            ]
        }
    }
    pub fn list(&self, i: u32) -> &[u64] {
        let j = i as usize;
        &self.rows[self.starts[j]..self.starts[j + 1]]
    }
    pub fn finish(&mut self) -> Vec<u32> {
        self.heads = vec![];
        self.prev = vec![];
        let wide = &self.wide;
        if wide.is_empty() {
            self.rows.sort_unstable()
        } else {
            self.rows.sort_unstable_by_key(|&r| {
                if r & 255 == 0 {
                    let [i, p, j, _, _] = wide[(r >> 8) as usize];
                    (i, p, j)
                } else {
                    (
                        (r >> 40) as u32,
                        (r >> 24) as u32 & 65535,
                        (r >> 16) as u32 & 255,
                    )
                }
            });
        }
        self.starts = vec![0; self.offsets.len() + 1];
        for r in &self.rows {
            let id = if r & 255 == 0 {
                wide[(r >> 8) as usize][0]
            } else {
                (r >> 40) as u32
            };
            self.starts[id as usize + 1] += 1;
        }
        for i in 1..self.starts.len() {
            self.starts[i] += self.starts[i - 1];
        }
        let mut ids = (0..self.offsets.len() as u32).collect::<Vec<_>>();
        ids.sort_unstable_by(|&i, &j| self.name(i).cmp(self.name(j)));
        ids
    }
}
#[test]
fn collision_and_width() {
    let mut a = Arena::default();
    assert_ne!(a.intern("a", 42).unwrap(), a.intern("b", 42).unwrap());
    for r in [[2, 256, 1, 2], [1, 1, 65536, 90000], [2, 255, 255, 65535]] {
        a.push("x", r).unwrap();
    }
    let ids = a.finish();
    assert_eq!(
        a.list(ids[2])
            .iter()
            .map(|r| a.expand(r))
            .collect::<Vec<_>>(),
        [[1, 1, 65536, 90000], [2, 255, 255, 65535], [2, 256, 1, 2]]
    );
}

#[test]
fn spill_lifecycle() {
    use std::os::unix::fs::FileExt;
    let mut s = Spill::new(&std::env::temp_dir()).unwrap();
    let row = s.append(vec![1, 2, 3]).unwrap();
    assert!(s.read(row).is_err());
    s.rewind().unwrap();
    assert!(s.append(vec![0]).is_err());
    assert_eq!(s.read(row).unwrap(), [1, 2, 3]);
    let mut byte = [0];
    s.file.get_ref().read_exact_at(&mut byte, 0).unwrap();
    byte[0] ^= 1;
    s.file.get_ref().write_all_at(&byte, 0).unwrap();
    assert!(s.read(row).is_err());
}
