//! Benchmark-only. Cache keys include the exact encoded bytes, codec,
//! decoded length and CRC. Always perform the actual positional read.
use dostoevsky_format::crc32c;
use std::{cell::RefCell, io, time::Instant};
struct Entry {
    crc: u32,
    lz: bool,
    encoded: Vec<u8>,
    plain: Vec<u8>,
}
struct State {
    stats: [u64; 6],
    cache: Vec<Option<Entry>>,
    fresh: bool,
}
thread_local! {static STATE:RefCell<State>=const{RefCell::new(State{stats:[0;6],cache:vec![],fresh:false})};}
pub fn configure(cache: bool, fresh: bool) {
    STATE.with_borrow_mut(|s| {
        s.fresh = fresh;
        s.stats = [0; 6];
        s.cache.clear();
        if cache {
            s.cache.resize_with(512, || None)
        }
    });
}
pub fn take() -> [u64; 6] {
    STATE.with_borrow_mut(|s| std::mem::take(&mut s.stats))
}
pub(super) fn one_shot() -> bool {
    STATE.with_borrow(|s| s.fresh)
}
pub(super) fn decode(
    lz: bool,
    src: &[u8],
    dst: &mut [u8],
    crc: u32,
    decode: impl FnOnce(&mut [u8]) -> io::Result<usize>,
) -> io::Result<()> {
    let slot = crc as usize % 512;
    if STATE.with_borrow_mut(|s| {
        s.stats[0] += 1;
        if let Some(Some(e)) = s.cache.get(slot) {
            if e.crc == crc && e.lz == lz && e.encoded == src && e.plain.len() == dst.len() {
                dst.copy_from_slice(&e.plain);
                s.stats[1] += 1;
                return true;
            }
        }
        false
    }) {
        return Ok(());
    }
    let now = Instant::now();
    let n = decode(dst)?;
    let t = now.elapsed().as_nanos() as u64;
    let now = Instant::now();
    if n != dst.len() || crc32c::checksum(dst) != crc {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let check = now.elapsed().as_nanos() as u64;
    STATE.with_borrow_mut(|s| {
        s.stats[2] += n as u64;
        s.stats[3] += t;
        s.stats[4] += check;
        if let Some(e) = s.cache.get_mut(slot) {
            *e = Some(Entry {
                crc,
                lz,
                encoded: src.to_vec(),
                plain: dst.to_vec(),
            });
        }
    });
    Ok(())
}
pub(super) fn directory(start: Instant) {
    STATE.with_borrow_mut(|s| s.stats[5] += start.elapsed().as_nanos() as u64)
}
thread_local! {
    static EXTRA:RefCell<[u64;18]>=const{RefCell::new([0;18])};
    static LEGACY:bool=std::env::var_os("TRIAL_LEGACY").is_some();
}
pub fn legacy() -> bool {
    LEGACY.with(|v| *v)
}
pub fn extra() -> [u64; 18] {
    EXTRA.with_borrow_mut(std::mem::take)
}
pub fn add(i: usize, n: u64) {
    EXTRA.with_borrow_mut(|a| a[i] += n)
}
pub struct Time(usize, Instant);
impl Drop for Time {
    fn drop(&mut self) {
        add(self.0, self.1.elapsed().as_nanos() as u64)
    }
}
pub fn timer(i: usize) -> Time {
    Time(i, Instant::now())
}

// Independent of the lexical page timers. End-to-end traces may read
// both after a single operation without mixing time and event counts.
thread_local! {
    static FETCH:RefCell<[u64;4]>=const{RefCell::new([0;4])};
}
pub fn fetch() -> [u64; 4] {
    FETCH.with_borrow_mut(std::mem::take)
}
pub(crate) struct FetchTimer(usize, Instant);
impl Drop for FetchTimer {
    fn drop(&mut self) {
        FETCH.with_borrow_mut(|a| a[self.0] += self.1.elapsed().as_nanos() as u64)
    }
}
pub(crate) fn fetch_timer(i: usize) -> FetchTimer {
    FetchTimer(i, Instant::now())
}

thread_local! {
    static ANCHORS: RefCell<[u64;2]> = const { RefCell::new([0;2]) };
    static ROUTES: RefCell<[u64; 4]> = const { RefCell::new([0; 4]) };
}
pub(crate) fn route(i: usize, n: u64) {
    ROUTES.with_borrow_mut(|r| r[i] += n);
}
/// Cold candidates, successful refinements, locked offsets, full retries.
pub fn routes() -> [u64; 4] {
    ROUTES.with_borrow_mut(std::mem::take)
}

pub(crate) fn anchor(failed: bool) {
    ANCHORS.with_borrow_mut(|counts| counts[usize::from(failed)] += 1);
}
/// Already within a stride, attempted refinement without a usable result.
pub fn anchors() -> [u64; 2] {
    ANCHORS.with_borrow_mut(std::mem::take)
}
