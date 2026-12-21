//! Local rebuildable accelerator. The journal and live head remain authoritative.
use super::*;
use dostoevsky_format::crc32c::checksum;
const ROWS: u64 = 84;
const PAGE: u64 = 4096;
pub(super) struct Pages {
    file: File,
    pub count: u64,
}
impl Pages {
    pub fn open(dir: &Path, writer: bool) -> Result<Self> {
        let p = dir.join(".dostoevsky-memory/anchors.bin");
        let f = fs::OpenOptions::new()
            .read(true)
            .write(writer)
            .create(writer)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(p)
            .map_err(from_io)?;
        let m = f.metadata().map_err(from_io)?;
        require(m.is_file() && m.nlink() == 1)?;
        let mut this = Self { file: f, count: 0 };
        let n = m.len() / PAGE;
        require(m.len() % PAGE == 0)?;
        if n > 0 {
            let last = this.page(n - 1)?;
            this.count = (n - 1) * ROWS + num(&last[16..24]);
        }
        Ok(this)
    }
    fn page(&self, i: u64) -> Result<[u8; 4096]> {
        let mut b = [0; 4096];
        self.file
            .read_exact_at(&mut b, i.checked_mul(PAGE).ok_or_else(bad)?)
            .map_err(from_io)?;
        let crc = u32::from_le_bytes(b[60..64].try_into().unwrap());
        b[60..64].fill(0);
        require(
            &b[..8] == b"DANCH001"
                && num(&b[8..16]) == i
                && (1..=ROWS).contains(&num(&b[16..24]))
                && checksum(&b) == crc,
        )?;
        Ok(b)
    }
    pub fn get(&self, i: u64) -> Result<[u8; 48]> {
        let page = self.page(i / ROWS)?;
        require(i % ROWS < num(&page[16..24]))?;
        let pos = 64 + 48 * (i % ROWS) as usize;
        Ok(page[pos..pos + 48].try_into().unwrap())
    }
    pub fn writer(&self) -> Result<Writer<'_>> {
        Ok(Writer {
            pages: self,
            n: self.count,
            b: if self.count.is_multiple_of(ROWS) {
                [0; 4096]
            } else {
                self.page(self.count / ROWS)?
            },
        })
    }
}
pub(super) struct Writer<'a> {
    pages: &'a Pages,
    n: u64,
    b: [u8; 4096],
}
impl Writer<'_> {
    pub fn push(&mut self, row: [u8; 48]) -> Result<()> {
        let pos = 64 + 48 * (self.n % ROWS) as usize;
        self.b[pos..pos + 48].copy_from_slice(&row);
        self.n += 1;
        if self.n.is_multiple_of(ROWS) {
            self.save()?;
        }
        Ok(())
    }
    fn save(&mut self) -> Result<()> {
        let i = (self.n - 1) / ROWS;
        self.b[..8].copy_from_slice(b"DANCH001");
        self.b[8..16].copy_from_slice(&i.to_le_bytes());
        self.b[16..24].copy_from_slice(&(self.n - i * ROWS).to_le_bytes());
        let crc = checksum(&self.b);
        self.b[60..64].copy_from_slice(&crc.to_le_bytes());
        self.pages.file.write_all_at(&self.b, i * PAGE).map_err(from_io)?;
        self.b.fill(0);
        Ok(())
    }
    pub fn finish(mut self) -> Result<()> {
        if self.n != self.pages.count {
            if !self.n.is_multiple_of(ROWS) {
                self.save()?;
            }
            self.pages.file.sync_data().map_err(from_io)?;
        }
        Ok(())
    }
}
