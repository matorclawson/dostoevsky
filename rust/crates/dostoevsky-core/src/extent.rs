//! A logical, immutable positional source. Implementations must keep the
//! same generation pinned and reject reads outside the logical extent.
use std::{
    fs::File,
    io::{self, Read},
    os::unix::fs::FileExt,
    sync::Arc,
};
pub trait ExtentReader: Send + Sync {
    fn byte_len(&self) -> io::Result<u64>;
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}
/// A file or a virtual extent. Sequential cursors own no descriptors.
pub enum Input {
    Native(File),
    Virtual(Arc<dyn ExtentReader>),
}
impl Input {
    pub fn byte_len(&self) -> io::Result<u64> {
        match self {
            Self::Native(f) => Ok(f.metadata()?.len()),
            Self::Virtual(r) => r.byte_len(),
        }
    }
    pub fn read_exact_at(&self, b: &mut [u8], at: u64) -> io::Result<()> {
        match self {
            Self::Native(f) => f.read_exact_at(b, at),
            Self::Virtual(r) => r.read_exact_at(b, at),
        }
    }
    pub fn cursor(&self, offset: u64) -> io::Result<impl Read + '_> {
        let len = self.byte_len()?;
        if offset > len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(Position {
            file: self,
            at: offset,
            left: len - offset,
        })
    }
}
struct Position<'a> {
    file: &'a Input,
    at: u64,
    left: u64,
}
impl Read for Position<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.left.min(b.len() as u64) as usize;
        if n != 0 {
            self.file.read_exact_at(&mut b[..n], self.at)?;
            self.at += n as u64;
            self.left -= n as u64;
        }
        Ok(n)
    }
}
