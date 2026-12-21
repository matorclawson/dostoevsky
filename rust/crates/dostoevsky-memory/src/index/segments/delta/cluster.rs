//! DLIVE008. The offset entry stores the full key-state lookup key.
//! One operation can displace tied winners and invalidate the same offset.
use super::*;
#[derive(Default)]
pub(super) struct Images(HashMap<u64, Vec<u8>>);
fn item<'a>(c: &mut Cursor<'a>) -> Result<(u64, &'a [u8])> {
    let off = c.u64().ok_or_else(bad)?;
    let n = c.u32().ok_or_else(bad)? as usize;
    Ok((off, c.take(n).ok_or_else(bad)?))
}
impl Images {
    pub(super) fn read(&mut self, raw: Option<Vec<u8>>) -> Result<Stream> {
        let Some(v) = raw else { return Ok(Stream::default()) };
        let mut c = Cursor::new(&v);
        let mut s = Stream {
            high: c.u64().ok_or_else(bad)?,
            ..Stream::default()
        };
        while !c.finished() {
            let (off, d) = item(&mut c)?;
            if !s.ids.insert(off) || self.0.insert(off, d.to_vec()).is_some() {
                return Err(bad());
            }
        }
        Ok(s)
    }
    pub(super) fn removed(
        &mut self,
        cut: &LiveCut,
        member: &mut store::Membership<'_>,
        streams: &mut FoldMap<String, Stream>,
        off: u64,
    ) -> Result<Option<Vec<u8>>> {
        if let Some(doc) = self.0.remove(&off) {
            return Ok(Some(doc));
        }
        let Some(key) = member.get(off)? else { return Ok(None) };
        let name = std::str::from_utf8(key.strip_prefix(b"k").ok_or_else(bad)?).map_err(|_| bad())?;
        if !streams.contains_key(name) {
            streams.insert(name.into(), self.read(cut.get(&key)?)?);
        }
        self.0.remove(&off).map(Some).ok_or_else(bad)
    }
    pub(super) fn finish(mut self, out: &mut Writes, streams: FoldMap<String, Stream>) -> Result<()> {
        for (name, s) in streams {
            let k = mask(b'k', name.as_bytes());
            let mut v = s.high.to_le_bytes().to_vec();
            for off in s.ids {
                let data = if let Some(old) = self.0.remove(&off) {
                    old
                } else {
                    out.insert(doc_key(off), k.clone()).ok_or_else(bad)?
                };
                if v.len() + data.len() + 12 + k.len() + 8 > MAX_ROW {
                    return Err(limit());
                }
                write_u64(&mut v, off);
                write_u32(&mut v, data.len() as u32);
                v.extend(data)
            }
            out.insert(k, v);
        }
        if !self.0.is_empty() {
            return Err(bad());
        }
        Ok(())
    }
}
impl LiveCut {
    pub(super) fn expand_doc(&self, off: u64, k: Vec<u8>) -> Result<Vec<u8>> {
        if !self.clustered {
            return Ok(k);
        }
        if k.first() != Some(&b'k') {
            return Err(bad());
        }
        let data = self.get(&k)?.ok_or_else(bad)?;
        let mut c = Cursor::new(&data);
        c.u64().ok_or_else(bad)?;
        while !c.finished() {
            let (i, v) = item(&mut c)?;
            if i == off {
                return Ok(v.to_vec());
            }
            if i > off {
                break;
            }
        }
        Err(bad())
    }
}
