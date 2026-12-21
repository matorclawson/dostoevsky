//! Optional lab allocator. Track requested Rust bytes by allocating role, even
//! when another thread releases them. Never used for headline timing or RSS.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};
thread_local! {static ROLE:Cell<usize>=const{Cell::new(0)};}
static LIVE: [AtomicUsize; 7] = [const { AtomicUsize::new(0) }; 7];
static PEAK: [AtomicUsize; 7] = [const { AtomicUsize::new(0) }; 7];
pub struct Track;
pub fn enter(role: usize) -> Guard {
    assert!(role < LIVE.len());
    Guard(ROLE.replace(role))
}
pub struct Guard(usize);
impl Drop for Guard {
    fn drop(&mut self) {
        ROLE.set(self.0)
    }
}
pub fn sample() -> [usize; 14] {
    std::array::from_fn(|i| {
        if i < 7 {
            LIVE[i].load(Relaxed)
        } else {
            PEAK[i - 7].load(Relaxed)
        }
    })
}
fn padded(l: Layout) -> Option<Layout> {
    Layout::from_size_align(l.size().checked_add(l.align())?, l.align()).ok()
}
// SAFETY: the extra prefix is exactly one alignment unit. The tag byte precedes
// the aligned user pointer. Deallocation always uses the same extended layout.
// Default realloc/alloc_zeroed respect these alloc and dealloc methods.
unsafe impl GlobalAlloc for Track {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let Some(full) = padded(l) else {
            return std::ptr::null_mut();
        };
        let p = unsafe { System.alloc(full) };
        if p.is_null() {
            return p;
        }
        let i = ROLE.try_with(Cell::get).unwrap_or(0);
        let n = LIVE[i].fetch_add(l.size(), Relaxed) + l.size();
        PEAK[i].fetch_max(n, Relaxed);
        unsafe {
            p.write(i as u8);
            p.add(l.align())
        }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: allocated above, so layout construction cannot fail.
        unsafe {
            let base = p.sub(l.align());
            let i = base.read() as usize;
            LIVE[i].fetch_sub(l.size(), Relaxed);
            System.dealloc(base, padded(l).unwrap_unchecked())
        }
    }
}
