//! DMRUN006 keeps the existing checked logical page. Directory and payload
//! streams drain independently into one physical append cursor. The final
//! eight-byte locators are untrusted hints. Every decoded frame must still
//! match the run start, requested ordinal and CRC in Run::frame.
use super::*;
use dostoevsky_core::seglayer::{decode_index_page, encode_index_page};
pub(super) struct Writer {
    lz4: bool,
    pub(super) pos: u64,
    table: PageFile,
    split: usize,
    next: [usize; 2],
}
impl Writer {
    // Each worker owns its input start. Unlink immediately so
    // the locator table is reclaimed on worker exit, including failed jobs.
    pub fn new(root: &Path, lz4: bool, split: usize, start: u64) -> Result<Self> {
        let path = root.join(format!("merge-{start}-locators.tmp"));
        if let Err(e) = fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(from_io(e));
            }
        }
        let table = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(from_io)?;
        let table = ephemeral(table, &path).map_err(from_io)?;
        fs::remove_file(path).map_err(from_io)?;
        Ok(Self {
            lz4,
            pos: 0,
            table,
            split,
            next: [0, split],
        })
    }
    pub fn append(&mut self, file: &PageFile, first: usize, input: &[u8]) -> Result<usize> {
        if input.is_empty() {
            return Ok(0);
        }
        if !input.len().is_multiple_of(PAGE) {
            return Err(bad());
        }
        let end = first + input.len() / PAGE;
        let stream = usize::from(first >= self.split);
        if first != self.next[stream] || (stream == 0 && end > self.split) {
            return Err(bad());
        }
        self.next[stream] = end;
        let mut slots = Vec::with_capacity(input.len() / PAGE * 8);
        let mut block = [0u8; PAGE * 2];
        let mut output = Vec::with_capacity(input.len());
        let start = self.pos;
        for page in input.chunks_exact(PAGE) {
            let n = encode_index_page(self.lz4, page.try_into().unwrap(), &mut block).map_err(from_io)?;
            let bytes = if n < PAGE { &block[..n] } else { page };
            slots.extend_from_slice(&self.pos.to_le_bytes()[..6]);
            slots.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
            self.pos = self
                .pos
                .checked_add(bytes.len() as u64)
                .filter(|v| *v < 1 << 48)
                .ok_or_else(limit)?;
            output.extend_from_slice(bytes);
        }
        self.table.write_all_at(&slots, 8 * first as u64).map_err(from_io)?;
        file.write_all_at(&output, start).map_err(from_io)?;
        Ok(output.len())
    }
    pub fn finish(self, file: &PageFile, count: usize) -> Result<u64> {
        if self.next != [self.split, count] || logical(&self.table).map_err(from_io)? != 8 * count as u64 {
            return Err(bad());
        }
        let mut buf = [0; 64 << 10];
        let mut at = 0;
        while at < count * 8 {
            let n = buf.len().min(count * 8 - at);
            self.table.read_exact_at(&mut buf[..n], at as u64).map_err(from_io)?;
            file.write_all_at(&buf[..n], self.pos + at as u64).map_err(from_io)?;
            at += n;
        }
        Ok(self.pos + 8 * count as u64)
    }
}
pub(super) fn decode(run: &Run, dir: u64, i: u32, out: &mut [u8]) -> Result<()> {
    if i as usize >= run.len.div_ceil(DATA) {
        return Err(bad());
    }
    let mut slot = [0u8; 8];
    let size = if run.wide { 8 } else { 6 };
    run.file
        .read_exact_at(&mut slot[..size], dir + size as u64 * i as u64)
        .map_err(from_io)?;
    let n = u16::from_le_bytes([slot[size - 2], slot[size - 1]]) as usize;
    slot[size - 2..].fill(0);
    let at = u64::from_le_bytes(slot);
    if n == 0 || n > PAGE || at + n as u64 > dir {
        return Err(bad());
    }
    if n == PAGE {
        run.file.read_exact_at(out, at).map_err(from_io)?
    } else {
        let mut encoded = [0; PAGE];
        run.file.read_exact_at(&mut encoded[..n], at).map_err(from_io)?;
        #[cfg(all(feature = "codec-probe", feature = "index-codecs"))]
        let _inflate = dostoevsky_core::seglayer::probe::timer(7 + (run.level > 1) as usize);
        decode_index_page(run.lz4, &encoded[..n], out.try_into().unwrap()).map_err(from_io)?;
    }
    Ok(())
}
