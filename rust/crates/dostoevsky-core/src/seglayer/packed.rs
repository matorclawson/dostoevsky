//! Stable logical offsets into sealed v3 segments. The outer container has
//! independent Zstd or LZ4 frames up to 16 KiB. Probe builds can also
//! write experimental variable boundaries for disposable stores.
use super::*;
pub(crate) trait Source {
    fn first_chunk(&self, _at: u64, n: usize) -> usize {
        n
    }
    fn read_logical(&self, dst: &mut [u8], at: u64) -> io::Result<usize>;
}
impl Source for File {
    fn read_logical(&self, dst: &mut [u8], at: u64) -> io::Result<usize> {
        read_full_at(self, dst, at)
    }
}
pub(crate) struct Sealed {
    pub(super) file: File,
    pub(crate) len: i64,
    #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
    blocks: Vec<Block>,
    #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
    lz4: bool,
}
impl Sealed {
    pub(crate) fn raw(file: File, len: i64) -> Self {
        Self {
            file,
            len,
            #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
            blocks: vec![],
            #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
            lz4: false,
        }
    }
    /// Capacity and WAL budgets use logical bytes. Do not load the entire
    /// frame directory merely to recover a segment length.
    pub(crate) fn logical_size(path: &Path, _id: u64) -> io::Result<i64> {
        #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
        {
            let f = File::open(path)?;
            let mut h = [0; 32];
            let n = read_full_at(&f, &mut h, 0)?;
            if is_magic(&h[..8]) {
                if n != 32 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                return Ok(header_len(&h, _id)? as i64);
            }
            if &h[..8] != SEG_SIGNATURE {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(std::fs::metadata(path)?.len() as i64)
    }
    pub(crate) fn open(path: &Path, _id: u64) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
        {
            let mut magic = [0; 8];
            // Leave short or damaged legacy headers to the v3/v4 scanner,
            // which supplies the canonical segment ID and offset diagnostics.
            if read_full_at(&file, &mut magic, 0)? == 8 && is_magic(&magic) {
                return Self::decode(file, len, _id);
            }
        }
        Ok(Self::raw(file, len as i64))
    }
}
impl Source for Sealed {
    fn first_chunk(&self, _at: u64, n: usize) -> usize {
        #[cfg(any(feature = "sealed-zstd", feature = "sealed-lz4"))]
        if !self.blocks.is_empty() {
            #[cfg(feature = "codec-probe")]
            if probe::legacy() {
                return n;
            }
            if let Some((_, available)) = self.block_at(_at as usize) {
                return n.min(available);
            }
        }
        n
    }
    fn read_logical(&self, dst: &mut [u8], at: u64) -> io::Result<usize> {
        #[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
        if !self.blocks.is_empty() {
            return self.unpack(dst, at);
        }
        self.file.read_logical(dst, at)
    }
}
#[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
pub(super) use codec::pack;
#[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
use codec::*;
#[cfg(any(feature = "sealed-lz4", feature = "sealed-zstd"))]
pub(crate) mod codec {
    use super::*;
    #[cfg(feature = "sealed-zstd")]
    use std::ffi::c_void;
    use std::io::{BufWriter, Write};
    pub(super) const MAGIC: &[u8; 8] = b"DOSTZ001";
    const LZ: &[u8; 8] = b"DOSTL001";
    pub(super) fn is_magic(m: &[u8]) -> bool {
        m == MAGIC || m == LZ || m == b"DOSTL002" || m == b"DOSTZ002"
    }
    const BLOCK: usize = 16384;
    const HEADER: usize = 32;
    const MAX_BLOCKS: usize = 1 << 19;
    #[cfg(feature = "sealed-zstd")]
    extern crate zstd_sys;
    #[cfg(feature = "sealed-zstd")]
    unsafe extern "C" {
        fn ZSTD_compress(dst: *mut c_void, cap: usize, src: *const c_void, len: usize, level: i32) -> usize;
        #[cfg(feature = "codec-probe")]
        fn ZSTD_decompress(dst: *mut c_void, cap: usize, src: *const c_void, len: usize) -> usize;
        fn ZSTD_createDCtx() -> *mut c_void;
        fn ZSTD_freeDCtx(ctx: *mut c_void) -> usize;
        fn ZSTD_decompressDCtx(ctx: *mut c_void, dst: *mut c_void, cap: usize, src: *const c_void, len: usize)
            -> usize;
    }
    #[cfg(feature = "sealed-zstd")]
    struct Decoder(*mut c_void);
    #[cfg(feature = "sealed-zstd")]
    impl Drop for Decoder {
        fn drop(&mut self) {
            // SAFETY: this thread owns the context until TLS destruction.
            unsafe {
                ZSTD_freeDCtx(self.0);
            }
        }
    }
    pub(crate) fn inflate(lz4: bool, src: &[u8], dst: &mut [u8]) -> io::Result<usize> {
        if lz4 {
            #[cfg(feature = "sealed-lz4")]
            return lz4_flex::block::decompress_into(src, dst).map_err(|_| bad());
        } else {
            #[cfg(feature = "sealed-zstd")]
            {
                #[cfg(feature = "codec-probe")]
                if probe::one_shot() {
                    return Ok(unsafe {
                        ZSTD_decompress(dst.as_mut_ptr().cast(), dst.len(), src.as_ptr().cast(), src.len())
                    });
                }
                thread_local! {static DECODER:Decoder=Decoder(unsafe{ZSTD_createDCtx()});}
                return DECODER.with(|d| {
                    if d.0.is_null() {
                        return Err(io::ErrorKind::OutOfMemory.into());
                    }
                    // SAFETY: private synchronous decoder and disjoint slices with exact capacities.
                    Ok(unsafe {
                        ZSTD_decompressDCtx(d.0, dst.as_mut_ptr().cast(), dst.len(), src.as_ptr().cast(), src.len())
                    })
                });
            }
        }
        #[allow(unreachable_code)]
        Err(bad())
    }
    pub(crate) fn encode(lz4: bool, src: &[u8], dst: &mut [u8]) -> io::Result<usize> {
        if lz4 {
            #[cfg(feature = "sealed-lz4")]
            return lz4_flex::block::compress_into(src, dst).map_err(|_| bad());
        } else {
            #[cfg(feature = "sealed-zstd")]
            // SAFETY: disjoint slices, checked output size before slicing.
            return Ok(unsafe { ZSTD_compress(dst.as_mut_ptr().cast(), dst.len(), src.as_ptr().cast(), src.len(), 1) });
        }
        #[allow(unreachable_code)]
        Err(bad())
    }
    fn bad() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, "invalid sealed block or directory")
    }
    pub(super) fn header_len(h: &[u8; HEADER], id: u64) -> io::Result<u64> {
        let len = le64(&h[16..]);
        if !is_magic(&h[..8])
            || le64(&h[8..]) != id
            || len == 0
            || len > (MAX_BLOCKS * BLOCK) as u64
            || le32(&h[28..]) != crc32c::checksum(&h[..28])
        {
            return Err(bad());
        }
        Ok(len)
    }
    pub(super) struct Block {
        at: u64,
        end: usize,
        len: usize,
        crc: u32,
    }
    impl Sealed {
        pub(super) fn decode(file: File, physical: u64, id: u64) -> io::Result<Self> {
            #[cfg(feature = "codec-probe")]
            let now = std::time::Instant::now();
            let mut h = [0; HEADER];
            #[cfg(feature = "codec-probe")]
            let io = probe::fetch_timer(2);
            file.read_exact_at(&mut h, 0)?;
            #[cfg(feature = "codec-probe")]
            drop(io);
            let len = header_len(&h, id)?;
            let aligned = h[7] == b'2';
            let width = if aligned { 10 } else { 8 };
            let mut count = [0; 4];
            let n = if aligned {
                #[cfg(feature = "codec-probe")]
                let io = probe::fetch_timer(2);
                file.read_exact_at(&mut count, HEADER as u64)?;
                #[cfg(feature = "codec-probe")]
                drop(io);
                le32(&count) as usize
            } else {
                len.div_ceil(BLOCK as u64) as usize
            };
            if n == 0 || n > MAX_BLOCKS {
                return Err(bad());
            }
            let base = HEADER + if aligned { 4 } else { 0 };
            let mut table = vec![0; width * n];
            #[cfg(feature = "codec-probe")]
            let io = probe::fetch_timer(2);
            file.read_exact_at(&mut table, base as u64)?;
            #[cfg(feature = "codec-probe")]
            drop(io);
            if crc32c::checksum(&table) != le32(&h[24..]) {
                return Err(bad());
            }
            let mut at = (base + table.len()) as u64;
            let mut end = 0;
            let mut blocks = Vec::with_capacity(n);
            for item in table.chunks_exact(width) {
                let bytes = if aligned {
                    u16::from_le_bytes([item[8], item[9]]) as usize
                } else {
                    BLOCK.min(len as usize - end)
                };
                if bytes == 0 || bytes > BLOCK || end + bytes > len as usize {
                    return Err(bad());
                }
                end += bytes;
                let size = le32(item) as usize;
                if size == 0 || size > BLOCK * 2 {
                    return Err(bad());
                }
                blocks.push(Block {
                    end,
                    at,
                    len: size,
                    crc: le32(&item[4..]),
                });
                at += size as u64;
            }
            if at != physical || end != len as usize {
                return Err(bad());
            }
            #[cfg(feature = "codec-probe")]
            probe::directory(now);
            Ok(Self {
                file,
                len: len as i64,
                blocks,
                lz4: h[4] == b'L',
            })
        }
        pub(super) fn block_at(&self, pos: usize) -> Option<(usize, usize)> {
            let mut i = pos / BLOCK;
            if self.blocks.get(i)?.end <= pos {
                i = self.blocks.partition_point(|b| b.end <= pos)
            }
            Some((i, self.blocks.get(i)?.end - pos))
        }
        pub(super) fn unpack(&self, dst: &mut [u8], at: u64) -> io::Result<usize> {
            let mut done = 0;
            let mut plain = [0; BLOCK];
            let mut encoded = [0u8; 2 * BLOCK];
            while done < dst.len() && at + (done as u64) < self.len as u64 {
                let pos = at as usize + done;
                let (i, available) = self.block_at(pos).ok_or_else(bad)?;
                let block = &self.blocks[i];
                let src = &mut encoded[..block.len];
                #[cfg(feature = "codec-probe")]
                let io = probe::fetch_timer(3);
                self.file.read_exact_at(src, block.at)?;
                #[cfg(feature = "codec-probe")]
                drop(io);
                let want = block.end - if i == 0 { 0 } else { self.blocks[i - 1].end };
                #[cfg(feature = "codec-probe")]
                probe::decode(self.lz4, src, &mut plain[..want], block.crc, |out| {
                    inflate(self.lz4, src, out)
                })?;
                #[cfg(not(feature = "codec-probe"))]
                {
                    let got = inflate(self.lz4, src, &mut plain)?;
                    if got != want || crc32c::checksum(&plain[..want]) != block.crc {
                        return Err(bad());
                    }
                }
                let skip = want - available;
                let n = (dst.len() - done).min(want - skip);
                dst[done..done + n].copy_from_slice(&plain[skip..skip + n]);
                done += n;
            }
            Ok(done)
        }
    }
    // Probe-only encoder for disposable stores. Frame lengths include their CRC header.
    #[cfg(feature = "codec-probe")]
    fn boundaries(src: &File, len: u64, stride: bool) -> io::Result<Vec<u16>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut reader = std::io::BufReader::with_capacity(128 << 10, src.try_clone()?);
        reader.seek(SeekFrom::Start(SEG_HEADER_SIZE as u64))?;
        let mut at = SEG_HEADER_SIZE;
        let mut used = at;
        let mut sizes = vec![];
        while at < len as usize {
            let mut h = [0; FRAME3_HEADER];
            reader.read_exact(&mut h)?;
            let payload = le32(&h) as usize;
            if payload > FRAME3_MAX || crc32c::checksum(&h[..6]) != le32(&h[6..]) {
                return Err(bad());
            }
            let mut record = payload + FRAME3_HEADER;
            at += record;
            if at > len as usize {
                return Err(bad());
            }
            let cut = if stride && h[4] == F3_RECORD && payload >= 12 {
                let mut prefix = [0; 12];
                reader.read_exact(&mut prefix)?;
                reader.seek_relative(payload as i64 - 12)?;
                le64(&prefix[4..]).is_multiple_of(16)
            } else {
                reader.seek_relative(payload as i64)?;
                false
            };
            if used > 0 && (cut || used + record > BLOCK) {
                sizes.push(used as u16);
                used = 0;
            }
            while record > BLOCK {
                sizes.push(BLOCK as u16);
                record -= BLOCK;
            }
            used += record;
            if sizes.len() >= MAX_BLOCKS {
                return Err(bad());
            }
        }
        if used > 0 {
            sizes.push(used as u16)
        }
        Ok(sizes)
    }
    pub(in crate::seglayer) fn pack(dir: &Path, id: u64, src: &File, len: u64, lz4: bool) -> io::Result<()> {
        #[cfg(feature = "codec-probe")]
        let sizes = if std::env::var_os("TRIAL_ALIGN").is_some() {
            boundaries(src, len, std::env::var_os("TRIAL_STRIDE").is_some())?
        } else {
            vec![]
        };
        #[cfg(not(feature = "codec-probe"))]
        let sizes: Vec<u16> = vec![];
        pack_blocks(dir, id, src, len, lz4, &sizes)
    }
    fn pack_blocks(dir: &Path, id: u64, src: &File, len: u64, lz4: bool, sizes: &[u16]) -> io::Result<()> {
        let aligned = !sizes.is_empty();
        let count = if aligned {
            sizes.len() as u64
        } else {
            len.div_ceil(BLOCK as u64)
        };
        if count == 0 || count > MAX_BLOCKS as u64 {
            return Err(bad());
        }
        let path = join(dir, seg_name(id));
        let temp = join(dir, seg_tmp_name(id));
        let _ = std::fs::remove_file(&temp);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        let mut output = BufWriter::with_capacity(128 << 10, &file);
        let mut table = Vec::with_capacity(count as usize * 8);
        output.write_all(&vec![
            0;
            HEADER
                + if aligned {
                    4 + count as usize * 10
                } else {
                    count as usize * 8
                }
        ])?;
        let mut raw = [0; BLOCK];
        let mut buf = [0u8; 2 * BLOCK];
        let mut at = 0;
        for i in 0..count {
            let size = if aligned {
                sizes[i as usize] as usize
            } else {
                BLOCK.min((len - at) as usize)
            };
            let slice = &mut raw[..size];
            src.read_exact_at(slice, at)?;
            at += size as u64;
            let n = encode(lz4, slice, &mut buf)?;
            if n == 0 || n > buf.len() {
                return Err(bad());
            }
            table.extend((n as u32).to_le_bytes());
            table.extend(crc32c::checksum(slice).to_le_bytes());
            if aligned {
                table.extend((size as u16).to_le_bytes())
            }
            output.write_all(&buf[..n])?;
        }
        output.flush()?;
        let mut h = if lz4 { LZ } else { MAGIC }.to_vec();
        if aligned {
            h[7] = b'2';
        }
        h.extend(id.to_le_bytes());
        h.extend(len.to_le_bytes());
        h.extend(crc32c::checksum(&table).to_le_bytes());
        h.extend(crc32c::checksum(&h).to_le_bytes());
        if aligned {
            h.extend((count as u32).to_le_bytes());
        }
        h.extend(table);
        file.write_all_at(&h, 0)?;
        file.sync_all()?;
        if file.metadata()?.len() >= len {
            return std::fs::remove_file(temp);
        }
        std::fs::rename(temp, path)?;
        File::open(dir)?.sync_all()
    }

    #[cfg(all(test, feature = "codec-probe", feature = "sealed-lz4"))]
    #[test]
    fn aligned_blocks_bound_read_ahead_and_preserve_oversized_records() {
        use dostoevsky_format::frame3::append_frame3;
        let dir = std::env::temp_dir().join(format!(
            "align-test-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(seg_name(1));
        let mut data = vec![0; SEG_HEADER_SIZE];
        for i in 0..33u64 {
            let mut payload = vec![7; if i == 32 { 38000 } else { 700 }];
            payload[4..12].copy_from_slice(&i.to_le_bytes());
            append_frame3(&mut data, F3_RECORD, &payload).unwrap();
        }
        std::fs::write(&path, &data).unwrap();
        let src = File::open(&path).unwrap();
        for stride in [true, false] {
            let sizes = boundaries(&src, data.len() as u64, stride).unwrap();
            if stride {
                assert_eq!(sizes[0] as usize, SEG_HEADER_SIZE);
                assert_eq!(sizes[1] as usize, 16 * (700 + FRAME3_HEADER));
            } else {
                assert_eq!(sizes[0] as usize, SEG_HEADER_SIZE + 22 * (700 + FRAME3_HEADER));
            }
            pack_blocks(&dir, 1, &src, data.len() as u64, true, &sizes).unwrap();
            let f = Sealed::open(&path, 1).unwrap();
            let mut all = vec![0; data.len()];
            assert_eq!(f.read_logical(&mut all, 0).unwrap(), data.len());
            assert_eq!(all, data);
            assert_eq!(f.block_at(sizes[0] as usize - 3).unwrap().1, 3);
            let mut broken = std::fs::read(&path).unwrap();
            broken[HEADER + 4] ^= 1;
            std::fs::write(&path, broken).unwrap();
            assert!(Sealed::open(&path, 1).is_err());
        }
        crate::goos::remove_all(&dir).unwrap()
    }
}
